import { Command } from "commander";
import docs from "../docs/docs.json" with { type: "json" };

const BASE_URL = "https://docs.topk.io";
const DOCS_DIR = new URL("../docs", import.meta.url).pathname;

const program = new Command();

program
  .name("sdk-generate-docs-llms-txt")
  .description("CLI to generate llms.txt and llms-full.txt in the docs")
  .version("0.1.0");

type SlugEntry = { type: "slug"; slug: string; titlePrefix?: string; useFirstParagraph?: boolean; firstParagraphs?: number };
type ExternalEntry = { type: "external"; title: string; url: string; description?: string };
type Entry = SlugEntry | ExternalEntry;
type Section = { heading: string; entries: Entry[] };
type PageGroup = { group?: string; pages: string[] };

function stripLeadingMdxImports(text: string): string {
  const lines = text.split('\n');
  let i = 0;
  while (i < lines.length && (lines[i].trim() === '' || /^import\s+/.test(lines[i]))) {
    i++;
  }
  return lines.slice(i).join('\n');
}

function normalizeTabPages(tabPages: unknown): PageGroup[] {
  if (Array.isArray(tabPages))
    return tabPages.map((item) =>
      typeof item === "string" ? { pages: [item] } : (item as PageGroup)
    );
  if (typeof tabPages === "object" && tabPages !== null && "pages" in tabPages)
    return [tabPages as PageGroup];
  return [];
}

function slugToUrl(slug: string): string {
  return `${BASE_URL}/${slug.replace(/\/index$/, "")}`;
}

async function readFrontmatter(slug: string): Promise<{ title?: string; description?: string }> {
  const file = Bun.file(`${DOCS_DIR}/${slug}.mdx`);
  if (!(await file.exists())) return {};

  const text = await file.text();
  const match = text.match(/^---\n([\s\S]*?)\n---/);
  if (!match) return {};

  const fm = match[1];
  const title = fm.match(/^title:\s*["']?(.+?)["']?\s*$/m)?.[1];
  const description = fm.match(/^description:\s*["']?(.+?)["']?\s*$/m)?.[1];
  return { title, description };
}

async function readFirstParagraph(slug: string, count = 1): Promise<string | undefined> {
  const file = Bun.file(`${DOCS_DIR}/${slug}.mdx`);
  if (!(await file.exists())) return undefined;

  const text = await file.text();
  const body = stripLeadingMdxImports(text.replace(/^---\n[\s\S]*?\n---\n?/, ""));

  const collected: string[] = [];
  for (const block of body.split(/\n\n+/)) {
    const trimmed = block.trim();
    if (!trimmed) continue;
    if (trimmed.startsWith("#")) continue;
    if (trimmed.startsWith("<")) continue;
    if (trimmed.startsWith("```")) continue;
    collected.push(trimmed.replace(/\n/g, " "));
    if (collected.length >= count) break;
  }
  return collected.length > 0 ? collected.join(" ") : undefined;
}

function shiftHeadings(content: string, offset: number): string {
  return content.replace(/^(#{1,6})( )/gm, (_, hashes, space) =>
    "#".repeat(Math.min(hashes.length + offset, 6)) + space
  );
}

async function readPageContent(slug: string): Promise<string> {
  const file = Bun.file(`${DOCS_DIR}/${slug}.mdx`);
  if (!(await file.exists())) return "";

  const text = await file.text();
  return stripLeadingMdxImports(text.replace(/^---\n[\s\S]*?\n---\n?/, ""))
    .replace(/[ \t]+$/gm, "")                // strip trailing whitespace per line
    .trim();
}

// --- Navigation ---

const OVERVIEW_EXCLUDE = new Set(["cli", "quickstart"]);
const LLMS_EXCLUDE = new Set(["usage"]);

const API_ENTRIES: Entry[] = [
  { type: "slug", slug: "cli" },
  { type: "slug", slug: "sdk/topk-py/overview" },
  { type: "slug", slug: "sdk/topk-js/overview" },
  { type: "slug", slug: "sdk/topk-sql/overview" },
  { type: "slug", slug: "sdk/topk-es/overview" },
  {
    type: "external",
    title: "Rust SDK",
    url: "https://github.com/topk-io/topk/tree/main/topk-rs",
    description: "Get started with TopK using Rust SDK.",
  },
];

function buildSections(): Section[] {
  const sections: Section[] = [];

  // Documentation tab
  const docTab = docs.navigation.tabs.find((t) => t.tab === "Documentation");
  if (docTab) {
    for (const group of normalizeTabPages(docTab.pages)) {
      const isOverview = group.group === "Overview" || !group.group;
      const slugs = isOverview
        ? group.pages.filter((s) => !OVERVIEW_EXCLUDE.has(s))
        : group.pages.filter((s) => !LLMS_EXCLUDE.has(s));

      if (slugs.length === 0) continue;

      sections.push({
        heading: isOverview ? "Overview" : group.group!,
        entries: slugs.map((slug): Entry => ({ type: "slug", slug })),
      });

      // Agents tab is hidden from the site nav, so llms.txt is how agents find it
      if (isOverview) {
        const agentsTab = docs.navigation.tabs.find((t) => t.tab === "Agents");
        if (agentsTab) {
          sections.push({
            heading: "Agents",
            entries: normalizeTabPages(agentsTab.pages).flatMap((g) =>
              g.pages.map((slug): Entry => ({ type: "slug", slug }))
            ),
          });
        }
      }

      if (group.group === "Core Concepts") {
        sections.push({ heading: "APIs", entries: API_ENTRIES });
      }
    }
  }

  // Guides tab
  const guidesTab = docs.navigation.tabs.find((t) => t.tab === "Guides");
  if (guidesTab) {
    for (const group of normalizeTabPages(guidesTab.pages)) {
      if (!group.pages.length) continue;
      sections.push({
        heading: group.group ?? "Guides",
        entries: group.pages.map((slug): Entry => ({ type: "slug", slug })),
      });
    }
  }

  // CLI
  const cliTab = docs.navigation.tabs.find((t) => t.tab === "CLI");
  if (cliTab) {
    sections.push({
      heading: "CLI",
      entries: normalizeTabPages(cliTab.pages).flatMap((g) =>
        g.pages.map((slug): Entry => ({ type: "slug", slug }))
      ),
    });
  }

  // Python SDK Reference
  const pyTab = docs.navigation.tabs.find((t) => t.tab === "Python SDK");
  const pyRef = pyTab && normalizeTabPages(pyTab.pages).find((g) => g.group === "SDK Reference");
  if (pyRef) {
    sections.push({
      heading: "Python SDK Reference",
      entries: pyRef.pages.map((slug): Entry => ({ type: "slug", slug })),
    });
  }

  // JavaScript SDK Reference
  const jsTab = docs.navigation.tabs.find((t) => t.tab === "JavaScript SDK");
  const jsRef = jsTab && normalizeTabPages(jsTab.pages).find((g) => g.group === "SDK Reference");
  if (jsRef) {
    sections.push({
      heading: "JavaScript SDK Reference",
      entries: jsRef.pages.map((slug): Entry => ({ type: "slug", slug })),
    });
  }

  for (const heading of ["SQL", "Elasticsearch"]) {
    const tab = docs.navigation.tabs.find((t) => t.tab === heading);
    if (tab) {
      sections.push({
        heading,
        entries: normalizeTabPages(tab.pages).flatMap((g) =>
          g.pages.map((slug): Entry => ({ type: "slug", slug }))
        ),
      });
    }
  }

  // Database tab
  const dbTab = docs.navigation.tabs.find((t) => t.tab === "Database");
  if (dbTab) {
    const DB_CONCEPT_SLUGS = [
      "concepts/semantic-search",
      "concepts/vector-search",
      "concepts/sparse-vector-search",
      "concepts/multi-vector-search",
      "concepts/keyword-search",
      "concepts/true-hybrid-search",
    ];
    sections.push({
      heading: "Database APIs",
      entries: [
        { type: "slug", slug: "database", firstParagraphs: 2 },
        ...DB_CONCEPT_SLUGS.map((slug): Entry => ({ type: "slug", slug, titlePrefix: "TopK Database - " })),
      ],
    });
  }

  return sections;
}

// --- Renderers ---

const HEADER =
  "# TopK Documentation\n\n" +
  "> Hybrid retrieval engine: semantic, keyword (BM25), dense, sparse, and multi-vector search with filtering, custom ranking, and managed inference in one API.\n\n" +
  "Coding agents (Claude Code, Cursor, Codex, and others): install the TopK skill for correct API usage and the common mistakes to avoid: `npx skills add topk-io/topk --skill topk`.\n\n";

async function renderLinks(sections: Section[]): Promise<string> {
  let out = HEADER;
  for (const section of sections) {
    out += `## ${section.heading}\n\n`;
    for (const entry of section.entries) {
      if (entry.type === "external") {
        const line = `- [${entry.title}](${entry.url})`;
        out += entry.description ? `${line}: ${entry.description}\n` : `${line}\n`;
      } else {
        const { title, description: fmDesc } = await readFrontmatter(entry.slug);
        const description = (entry.useFirstParagraph || entry.firstParagraphs)
          ? await readFirstParagraph(entry.slug, entry.firstParagraphs ?? 1)
          : fmDesc;
        const displayTitle = `${entry.titlePrefix ?? ""}${title ?? entry.slug}`;
        const line = `- [${displayTitle}](${slugToUrl(entry.slug)})`;
        out += description ? `${line}: ${description}\n` : `${line}\n`;
      }
    }
    out += "\n";
  }
  return out.trimEnd() + "\n";
}

async function renderFull(sections: Section[]): Promise<string> {
  let out = HEADER;
  for (const section of sections) {
    out += `## ${section.heading}\n\n`;
    for (const entry of section.entries) {
      if (entry.type === "external") {
        out += `### ${entry.title}\n\n`;
        if (entry.description) out += `${entry.description}\n\n`;
        out += `URL: ${entry.url}\n\n`;
      } else {
        const { title } = await readFrontmatter(entry.slug);
        const displayTitle = `${entry.titlePrefix ?? ""}${title ?? entry.slug}`;
        const content = await readPageContent(entry.slug);
        out += `### ${displayTitle}\n\n`;
        out += `URL: ${slugToUrl(entry.slug)}\n\n`;
        if (content) out += `${shiftHeadings(content, 2)}\n\n`;
      }
    }
  }
  return out.trimEnd() + "\n";
}

// --- Commands ---

program.command("generate").action(async () => {
  const sections = buildSections();
  await Bun.write(`${DOCS_DIR}/llms.txt`, await renderLinks(sections));
  console.log("llms.txt generated successfully");
  await Bun.write(`${DOCS_DIR}/llms-full.txt`, await renderFull(sections));
  console.log("llms-full.txt generated successfully");
});

program.command("generate-links").action(async () => {
  const output = await renderLinks(buildSections());
  await Bun.write(`${DOCS_DIR}/llms.txt`, output);
  console.log("llms.txt generated successfully");
});

program.command("generate-full").action(async () => {
  const output = await renderFull(buildSections());
  await Bun.write(`${DOCS_DIR}/llms-full.txt`, output);
  console.log("llms-full.txt generated successfully");
});

program.parse();
