// usage: bun run utils/sync-readmes.ts

import fs from "fs/promises";
import path from "path";

const ROOT = path.resolve(import.meta.dir, "..");

type Source = {
  readme: string;
  output: string;
  frontmatter: Record<string, string>;
};

const SOURCES: Source[] = [
  {
    readme: path.join(ROOT, "topk-py", "README.md"),
    output: path.join(ROOT, "docs", "sdk", "topk-py", "overview.mdx"),
    frontmatter: {
      title: "Python SDK",
      description: "Get started with TopK using Python SDK.",
    },
  },
  {
    readme: path.join(ROOT, "topk-js", "README.md"),
    output: path.join(ROOT, "docs", "sdk", "topk-js", "overview.mdx"),
    frontmatter: {
      title: "JavaScript SDK",
      description: "Get started with TopK using JavaScript SDK.",
    },
  },
  {
    readme: path.join(ROOT, "topk-cli", "README.md"),
    output: path.join(ROOT, "docs", "cli.mdx"),
    frontmatter: {
      title: "CLI",
      description: "The command-line interface for TopK.",
      icon: "terminal",
    },
  },
  {
    readme: path.join(ROOT, "topk-es", "README.md"),
    output: path.join(ROOT, "docs", "sdk", "topk-es", "overview.mdx"),
    frontmatter: {
      title: "Elasticsearch API",
      description:
        "Use Elasticsearch clients with TopK. Explore supported endpoints, mappings, queries, and aggregations.",
    },
  },
  {
    readme: path.join(ROOT, "topk-sql", "README.md"),
    output: path.join(ROOT, "docs", "sdk", "topk-sql", "overview.mdx"),
    frontmatter: {
      title: "Overview",
      description:
        "Connect any PostgreSQL client to TopK and use SQL to create collections, insert data, and run search.",
    },
  },
];

function buildFrontmatter(fields: Record<string, string>): string {
  const lines = ["---"];
  for (const [key, value] of Object.entries(fields)) {
    lines.push(`${key}: "${value}"`);
  }
  lines.push("---");
  return lines.join("\n");
}

function stripReadmeHeader(content: string): string {
  const lines = content.split("\n");
  const out: string[] = [];
  let i = 0;

  // Skip leading image, h1, and "Full documentation" notice (plus their trailing blank lines)
  while (i < lines.length) {
    const line = lines[i];
    if (
      line.startsWith("![") ||
      line.startsWith("# ") ||
      line.trimStart().startsWith("**Full documentation is available")
    ) {
      i++;
      // Skip the blank line that follows
      if (lines[i]?.trim() === "") i++;
      continue;
    }
    break;
  }

  out.push(...lines.slice(i));
  return out.join("\n").replace(/^\n+/, "");
}

const CALLOUT_MAP: Record<string, string> = {
  NOTE: "Note",
  TIP: "Tip",
  IMPORTANT: "Info",
  WARNING: "Warning",
  CAUTION: "Danger",
};

function transformCallouts(content: string): string {
  return content.replace(
    // A bare `>` line separates blocks inside one callout, e.g. a sentence and a table.
    /^> \[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\n((?:>(?: [^\n]*)?\n)*)/gm,
    (_, type, body) => {
      const component = CALLOUT_MAP[type];
      const inner = body
        .split("\n")
        .map((line: string) => line.replace(/^> ?/, ""))
        .join("\n")
        .trim();
      return `<${component}>\n\n${inner}\n\n</${component}>\n`;
    }
  );
}

function stripSection(content: string, heading: string): string {
  const lines = content.split("\n");
  const out: string[] = [];
  let i = 0;

  while (i < lines.length) {
    if (lines[i].trim() === heading) {
      i++;
      while (i < lines.length && !/^##\s+/.test(lines[i])) {
        i++;
      }
      while (out.length > 0 && out[out.length - 1].trim() === "") {
        out.pop();
      }
      continue;
    }

    out.push(lines[i]);
    i++;
  }

  return out.join("\n").replace(/\n{3,}/g, "\n\n").trim();
}

async function syncReadme(source: Source): Promise<void> {
  try {
    await fs.access(source.readme);
  } catch {
    console.log(`Skipping ${source.readme} (not found)`);
    return;
  }

  const content = await fs.readFile(source.readme, "utf-8");
  const body = transformCallouts(stripSection(stripReadmeHeader(content), "## Documentation"));
  const frontmatter = buildFrontmatter(source.frontmatter);
  const output = `${frontmatter}\n\n${body}\n`;

  await fs.writeFile(source.output, output, "utf-8");
  console.log(
    `Synced ${path.relative(ROOT, source.readme)} → ${path.relative(ROOT, source.output)}`
  );
}

for (const source of SOURCES) {
  await syncReadme(source);
}
