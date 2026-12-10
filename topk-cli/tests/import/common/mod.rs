mod dest;
pub mod seed;
mod src;

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{self, Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use clap::{Args, Command, FromArgMatches};
use futures::TryStreamExt;
use serde_json::Value;
use tempfile::TempDir;
use test_context::AsyncTestContext;
use tokio::sync::OnceCell;
use topk::client::ManagementClient;
use topk::commands::import::ImportArgs;
use topk::config::{Args as ConfigArgs, Config};
use topk::import::source::{Cursor, PartId, Resume, Source, Uri};
use topk::import::{
    Destination, Error, Event, ExecuteOpts, ImportStream, Plan, Run, RunId, RunOptions, Schema,
    Sink, Spec, To,
};
use topk::Scope;
use topk_rs::client::retry::RetryConfig;
use topk_rs::proto::v1::data::Document;
use topk_rs::{doc, Client};

use crate::common::session::CliTestContext;

macro_rules! spec {
    () => {
        $crate::import::common::spec("")
    };
    ($($arg:tt)*) => {
        $crate::import::common::spec(&format!($($arg)*))
    };
}

macro_rules! args {
    ($($arg:tt)*) => {
        $crate::import::common::args(&format!($($arg)*))
    };
}

macro_rules! opts {
    ($ctx:expr) => {
        $ctx.opts("")
    };
    ($ctx:expr, $($arg:tt)*) => {
        $ctx.opts(&format!($($arg)*))
    };
}

macro_rules! topk {
    ($ctx:expr, in $dir:expr, $($arg:tt)*) => {
        $ctx.topk(Some($dir.as_ref()), format!($($arg)*)).await
    };
    ($ctx:expr, $($arg:tt)*) => {
        $ctx.topk(None, format!($($arg)*)).await
    };
}

macro_rules! anon {
    ($ctx:expr, $($arg:tt)*) => {
        $ctx.anon(format!($($arg)*))
    };
}

macro_rules! spawn {
    ($ctx:expr, $($arg:tt)*) => {
        $ctx.spawn(format!($($arg)*)).await
    };
}

/// Compares what `$run` printed with `tests/snapshots/import/<name>.snap`.
macro_rules! snap {
    ($ctx:expr, $name:expr, $run:expr) => {{
        let mut settings = ::insta::Settings::clone_current();
        settings.set_snapshot_path("../snapshots/import");
        settings.set_prepend_module_to_snapshot(false);
        settings.add_filter(
            r"(state/|--resume |run )[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}",
            "$1<run>",
        );
        settings.add_filter(r"<collection>_[0-9a-f]{8}", "<collection>_[id]");
        settings.add_filter(r"/private<dir>", "<dir>");
        settings.add_filter(r"\[env: ([A-Z_]+)=[^\]]*\]", "[env: $1=<value>]");
        settings.add_filter(r"(?m)(^Imported[^\n]* · )[^\n]+$", "$1<time>");
        settings.bind(|| ::insta::assert_snapshot!($name, $ctx.shown(&$run)));
    }};
}

/// The plan flags of an import line, parsed as the command parses them.
pub fn spec(flags: &str) -> Spec {
    Spec::from_arg_matches(
        &Spec::augment_args(Command::new("spec"))
            .no_binary_name(true)
            .try_get_matches_from(shlex::split(flags).expect("shell words"))
            .unwrap_or_else(|error| panic!("{error}")),
    )
    .unwrap()
}

/// The arguments of an import line, parsed as the command parses them.
pub fn args(line: &str) -> Result<ImportArgs, clap::Error> {
    let args = ImportArgs::from_arg_matches(
        &ImportArgs::augment_args(Command::new("import"))
            .no_binary_name(true)
            .try_get_matches_from(shlex::split(line).expect("shell words"))?,
    )?;
    if args.resume.is_none() {
        Uri::parse(args.source.as_ref().unwrap().as_ref(), args.format)
            .map_err(|error| clap::Error::raw(clap::error::ErrorKind::ValueValidation, error))?;
    }
    Ok(args)
}

/// Three books, typed as a plan reads them back from a seeded source; SQLite reads `in_print` as
/// 0 or 1.
pub fn books() -> Vec<Document> {
    vec![
        doc!(
            "_id" => "mockingbird",
            "title" => "To Kill a Mockingbird",
            "author" => "Lee",
            "published_year" => 1960_i64,
            "rating" => 4.3,
            "in_print" => true
        ),
        doc!(
            "_id" => "nineteen_eighty_four",
            "title" => "1984",
            "author" => "Orwell",
            "published_year" => 1949_i64,
            "rating" => 4.2,
            "in_print" => true
        ),
        doc!(
            "_id" => "pride",
            "title" => "Pride and Prejudice",
            "author" => "Austen",
            "published_year" => 1813_i64,
            "rating" => 4.3,
            "in_print" => false
        ),
    ]
}

/// A checkpoint at `cursor`, `consumed` rows in.
pub fn after(cursor: Cursor, consumed: u64) -> Resume {
    Resume {
        open: vec![(PartId::Scan, cursor)],
        done: Vec::new(),
        consumed,
    }
}

/// The refusal as the command prints it, causes included.
#[track_caller]
pub fn refused<T, E: std::error::Error + Send + Sync + 'static>(result: Result<T, E>) -> String {
    match result {
        Err(error) => format!("{:#}", anyhow::Error::new(error)),
        Ok(_) => panic!("expected a refusal"),
    }
}

/// A flag group as the CLI reads it from the environment.
fn from_env<T: Args + FromArgMatches>() -> T {
    let matches = T::augment_args(Command::new("test")).get_matches_from(["test"]);
    T::from_arg_matches(&matches).expect("arguments from the environment")
}

/// One test's temp directory and, once something asks for it, its TopK collection.
pub struct Ctx {
    dir: TempDir,
    collection: String,
    remote: OnceCell<Remote>,
    sources: AtomicUsize,
    elasticsearch: AtomicBool,
}

impl Ctx {
    /// A run planned from local books, without connecting to a destination.
    pub async fn local_run(&self, spec: Spec) -> Result<Run, Error> {
        let source = self.connect(self.src().docs(books())).await;
        let plan = self.plan(&source, spec, None).await?;
        self.offline(plan, self.opts("").0).await
    }

    pub async fn offline(&self, plan: Plan, options: RunOptions) -> Result<Run, Error> {
        Run::start(
            &self.path("state"),
            To::Collection {
                scope: Scope {
                    project_id: "p1".parse().unwrap(),
                    region: "unused".into(),
                },
                name: self.collection.clone(),
            },
            plan,
            options,
        )
        .await
    }

    pub async fn save(&self, run: Run) -> anyhow::Result<RunId> {
        let id = run.id;
        let source = self.connect(run.source(None, None)?).await;
        let mut events = run.execute(source, Refused, RetryConfig::default(), self.opts("").1);
        assert!(matches!(
            events.try_next().await?,
            Some(Event::Started { .. })
        ));
        Ok(id)
    }

    pub fn checkpoint(&self, id: RunId, resume: Resume) -> anyhow::Result<()> {
        let path = self.path(&format!("state/{id}.toml"));
        let mut state: toml::Table = toml::from_str(&std::fs::read_to_string(&path)?)?;
        state.insert(
            "progress".into(),
            toml::Value::Table(toml::Table::from_iter([(
                "After".into(),
                toml::Value::try_from(resume)?,
            )])),
        );
        std::fs::write(path, toml::to_string(&state)?)?;
        Ok(())
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// `src` connected the way the command connects it, one reader.
    pub async fn connect(&self, src: Uri) -> Source {
        match &src {
            Uri::Topk { collection, .. } => {
                let remote = self.remote().await;
                let collection = remote
                    .management
                    .collections()
                    .get(&remote.scope.project_id, collection)
                    .await
                    .unwrap();
                Source::topk(remote.client.clone(), collection).unwrap()
            }
            _ => Source::connect(src).await.unwrap(),
        }
    }

    pub async fn plan(
        &self,
        source: &Source,
        spec: Spec,
        existing: Option<&Schema>,
    ) -> Result<Plan, Error> {
        Plan::build(source, &spec, existing).await
    }

    pub async fn import(
        &self,
        source: Source,
        spec: Spec,
        opts: (RunOptions, ExecuteOpts),
    ) -> Result<ImportStream, Error> {
        let sink = self.dest().sink().await?;
        let plan = sink.plan(&source, &spec).await?;
        let run = self.start(plan, opts.0).await?;
        let retry = self.remote().await.client.config().retry_config().clone();
        Ok(run.execute(source, sink, retry, opts.1))
    }

    pub async fn execute(
        &self,
        plan: Plan,
        source: Source,
        (options, execute): (RunOptions, ExecuteOpts),
    ) -> Result<ImportStream, Error> {
        let remote = self.remote().await;
        let to = self.to().await;
        let sink = Destination::open(&remote.config, &to).await?;
        let run = Run::start(&self.path("state"), to, plan, options).await?;
        Ok(run.execute(source, sink, remote.config.retry_config(), execute))
    }

    pub async fn start(&self, plan: Plan, options: RunOptions) -> Result<Run, Error> {
        Run::start(&self.path("state"), self.to().await, plan, options).await
    }

    /// This test's collection in the remote project and region.
    pub async fn to(&self) -> To {
        To::Collection {
            scope: self.remote().await.scope.clone(),
            name: self.collection.clone(),
        }
    }

    /// The run this test left saved.
    pub async fn saved_run(&self) -> Result<Run, Error> {
        let saved = self.saved(".toml");
        let id = saved
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        Run::load(&self.path("state"), id).await
    }

    pub async fn resume(
        &self,
        mut run: Run,
        source: Source,
        flags: &str,
    ) -> Result<ImportStream, Error> {
        let args = args(&format!("--resume {} {flags}", run.id)).map_err(anyhow::Error::from)?;
        let (options, execute) = args.opts(Some(run.options()))?;
        run.set_options(options);
        let remote = self.remote().await;
        let sink = Destination::open(&remote.config, run.to()).await?;
        Ok(run.execute(source, sink, remote.config.retry_config(), execute))
    }

    /// A completed checkpoint fixture. Its locator can require credentials without
    /// connecting to that source to create the fixture.
    pub async fn finished_run(&self, locator: String, src: Uri) -> anyhow::Result<Run> {
        let source = self.connect(src).await;
        let mut plan = Plan::build(&source, &spec(""), None).await?;
        if plan.source != locator {
            plan.format = None;
        }
        plan.source = locator;
        let scope = Scope {
            project_id: "p1".parse()?,
            region: "unused".into(),
        };
        let (options, _) = self.opts("");
        let state = toml::Table::from_iter([
            (
                "to".into(),
                toml::Value::try_from(To::Collection {
                    scope,
                    name: "c".into(),
                })?,
            ),
            ("plan".into(), toml::Value::try_from(plan)?),
            ("options".into(), toml::Value::try_from(options)?),
            ("progress".into(), toml::Value::String("Done".into())),
        ]);
        let directory = self.path("state");
        let id: RunId = "12345678-1234-4234-8234-123456789abc".parse()?;
        std::fs::create_dir_all(&directory)?;
        std::fs::write(
            directory.join(format!("{id}.toml")),
            toml::to_string(&state)?,
        )?;
        Ok(Run::load(&directory, id).await?)
    }

    /// The run options these flags give, as the command builds them.
    pub fn opts(&self, flags: &str) -> (RunOptions, ExecuteOpts) {
        args(&format!("unused.parquet --to unused {flags}"))
            .unwrap_or_else(|error| panic!("{error}"))
            .opts(None)
            .unwrap()
    }

    /// The runs this test left saved, to resume.
    pub fn runs(&self) -> Vec<RunId> {
        std::fs::read_dir(self.path("state"))
            .unwrap()
            .filter_map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_str()?
                    .strip_suffix(".toml")?
                    .parse()
                    .ok()
            })
            .collect()
    }

    /// The rows this test's run skipped, as its report lists them.
    pub fn rejected(&self) -> Vec<Value> {
        std::fs::read_to_string(self.saved(".rejected.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Runs `topk` logged in, in `dir`. Leading `KEY=VALUE` words of `line` are environment
    /// variables, as in a shell.
    pub async fn topk(&self, dir: Option<&Path>, line: String) -> Output {
        Output::from(
            self.command(dir, line, &self.remote().await.config_dir)
                .output()
                .expect("run topk"),
        )
    }

    /// Runs `topk` logged out, like [`Ctx::topk`].
    pub fn anon(&self, line: String) -> Output {
        Output::from(
            self.command(None, line, &self.path("config"))
                .output()
                .expect("run topk"),
        )
    }

    /// Starts `topk` logged in, like [`Ctx::topk`], and returns without waiting for it.
    pub async fn spawn(&self, line: String) -> Child {
        self.command(None, line, &self.remote().await.config_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run topk")
    }

    fn command(&self, dir: Option<&Path>, line: String, config: &Path) -> process::Command {
        let words = shlex::split(&line).expect("shell words");
        let (env, args) = words.split_at(
            words
                .iter()
                .position(|word| {
                    !word.split_once('=').is_some_and(|(key, _)| {
                        !key.is_empty()
                            && key.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
                    })
                })
                .unwrap_or(words.len()),
        );
        let mut command = process::Command::new(env!("CARGO_BIN_EXE_topk"));
        command
            .current_dir(dir.unwrap_or(Path::new(".")))
            .args(args)
            .stdin(Stdio::null())
            .env_remove("TOPK_API_KEY")
            .env_remove("TOPK_PROJECT_ID")
            .env("TOPK_CONFIG_DIR", config)
            .env("TOPK_IMPORT_STATE_DIR", self.path("state"))
            .envs(env.iter().filter_map(|word| word.split_once('=')));
        command
    }

    /// What `run` printed, with this test's own names replaced so every run reads the same.
    pub fn shown(&self, run: &Output) -> String {
        let mut text = format!("{run:?}")
            .replace(&self.dir.path().display().to_string(), "<dir>")
            .replace(&self.collection, "<collection>");
        if let Some(remote) = self.remote.get() {
            text = text.replace(
                &format!(
                    "project {}, region {}",
                    remote.scope.project_id.as_str(),
                    remote.scope.region
                ),
                "project <project>, region <region>",
            );
            text = text.replace(
                &format!(
                    "  Project    {}\n  Region     {}",
                    remote.scope.project_id, remote.scope.region
                ),
                "  Project    <project>\n  Region     <region>",
            );
        }
        text
    }

    /// The one file a run left in this test's state directory whose name ends with `suffix`.
    fn saved(&self, suffix: &str) -> PathBuf {
        let files: Vec<PathBuf> = std::fs::read_dir(self.path("state"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with(suffix))
            .collect();
        match &files[..] {
            [file] => file.clone(),
            _ => panic!("expected one {suffix} file, found {files:?}"),
        }
    }

    async fn remote(&self) -> &Remote {
        self.remote
            .get_or_init(|| async {
                let session = CliTestContext::logged_out();
                session.login().await;
                let project_id = session.select_e2e_project();
                let config = Config::load(
                    from_env::<ConfigArgs>(),
                    Config::dir().expect("config directory"),
                )
                .await
                .expect("config");
                let region = std::env::var("TOPK_REGION").expect("TOPK_REGION");
                Remote {
                    management: ManagementClient::new(config.clone()).expect("management client"),
                    client: config
                        .data_client(project_id.clone(), &region)
                        .expect("data client"),
                    scope: Scope { project_id, region },
                    config_dir: Config::dir().expect("config directory"),
                    config,
                    _session: session,
                }
            })
            .await
    }
}

impl AsyncTestContext for Ctx {
    async fn setup() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("it")
            .rand_bytes(16)
            .tempdir()
            .unwrap();
        Ctx {
            collection: dir
                .path()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_ascii_lowercase(),
            dir,
            remote: OnceCell::new(),
            sources: AtomicUsize::new(0),
            elasticsearch: AtomicBool::new(false),
        }
    }

    async fn teardown(self) {
        if self.elasticsearch.load(Ordering::Relaxed) {
            if let Err(e) = seed::es::delete(&self.collection).await {
                println!("Teardown error deleting elasticsearch indices: {e}");
            }
        }
        if let Some(remote) = self.remote.get() {
            for name in [
                self.collection.clone(),
                format!("{}_source", self.collection),
            ] {
                match remote.client.collections().delete(&name).await {
                    Ok(()) | Err(topk_rs::Error::CollectionNotFound) => {}
                    Err(e) => println!("Teardown error deleting collection {name:?}: {e}"),
                }
            }
        }
    }
}

pub struct Refused;

impl Sink for Refused {
    async fn write(&self, _partition: Option<&str>, _docs: Vec<Document>) -> Result<(), Error> {
        Err(topk_rs::Error::PermissionDenied.into())
    }
}

struct Remote {
    management: ManagementClient,
    _session: CliTestContext,
    client: Client,
    scope: Scope,
    config_dir: PathBuf,
    config: Config,
}

/// What one run of the binary printed.
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The resume command the binary printed, from `import` on.
    #[track_caller]
    pub fn resume(&self) -> &str {
        self.stderr
            .lines()
            .filter(|line| line.contains("--resume"))
            .find_map(|line| line.split_once("topk "))
            .map(|(_, command)| command)
            .unwrap_or_else(|| panic!("no resume command\n{self:?}"))
    }
}

impl From<process::Output> for Output {
    fn from(output: process::Output) -> Self {
        Output {
            code: output.status.code().expect("exit code"),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "code: {}\nstdout:\n{}\nstderr:\n{}",
            self.code, self.stdout, self.stderr
        )
    }
}
