import type { ReactNode } from "react";
import CHANGELOG from "../../../CHANGELOG.md?raw";
import { GITHUB_URL } from "../lib/constants";

interface Section {
  title: string;
  items: string[];
}

interface Entry {
  version: string;
  date: string;
  intro: string;
  sections: Section[];
}

/** Released versions from the repository's CHANGELOG.md ("Unreleased" is skipped). */
function parse(md: string): Entry[] {
  const entries: Entry[] = [];
  let entry: Entry | null = null;
  let section: Section | null = null;
  for (const line of md.split("\n")) {
    const h2 = line.match(/^## (\S+)(?: — (.*))?$/);
    if (h2) {
      entry = /^\d/.test(h2[1]) ? { version: h2[1], date: h2[2] ?? "", intro: "", sections: [] } : null;
      if (entry) entries.push(entry);
      section = null;
    } else if (!entry) {
      continue;
    } else if (line.startsWith("### ")) {
      section = { title: line.slice(4).trim(), items: [] };
      entry.sections.push(section);
    } else if (line.startsWith("- ") && section) {
      section.items.push(line.slice(2).trim());
    } else if (/^\s+\S/.test(line) && section?.items.length) {
      section.items[section.items.length - 1] += " " + line.trim();
    } else if (line.trim() && !section) {
      entry.intro += (entry.intro ? " " : "") + line.trim();
    }
  }
  return entries;
}

/** `code`, **bold**, *italic*, [links](url) and #123; relative links point into the repository. */
function inline(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  const re = /`` ?(.+?) ?``|`([^`]+)`|\*\*(.+?)\*\*|\*([^*\s][^*]*)\*|\[([^\]]+)\]\(([^)]+)\)|#(\d+)\b/g;
  let last = 0;
  for (const m of text.matchAll(re)) {
    out.push(text.slice(last, m.index));
    const key = m.index;
    const code = m[1] ?? m[2];
    if (code !== undefined) {
      out.push(
        <code key={key} className="rounded bg-bg-card px-1 py-0.5 text-xs text-text-primary">
          {code}
        </code>,
      );
    } else if (m[3] !== undefined) {
      out.push(
        <strong key={key} className="text-text-primary">
          {inline(m[3])}
        </strong>,
      );
    } else if (m[4] !== undefined) {
      out.push(<em key={key}>{inline(m[4])}</em>);
    } else {
      const url = m[7] ? `${GITHUB_URL}/issues/${m[7]}` : m[6];
      out.push(
        <a
          key={key}
          href={/^https?:/.test(url) ? url : `${GITHUB_URL}/blob/main/${url}`}
          className="text-brand-cyan hover:underline"
        >
          {m[7] ? `#${m[7]}` : m[5]}
        </a>,
      );
    }
    last = m.index + m[0].length;
  }
  out.push(text.slice(last));
  return out;
}

const RELEASES = parse(CHANGELOG);

function Items({ items }: { items: string[] }) {
  return (
    <ul className="space-y-1.5 pl-4">
      {items.map((item) => (
        <li
          key={item}
          className="relative text-sm leading-relaxed text-text-muted before:absolute before:top-2.5 before:-left-3 before:h-1 before:w-1 before:rounded-full before:bg-text-dim"
        >
          {inline(item)}
        </li>
      ))}
    </ul>
  );
}

/** What's new first; the fixes ("**Fix:** …") fold away behind their count. */
function SectionItems({ items }: { items: string[] }) {
  const isFix = (item: string) => item.startsWith("**Fix:**");
  const fixes = items.filter(isFix).map((item) => item.replace(/^\*\*Fix:\*\*\s*/, ""));
  const news = items.filter((item) => !isFix(item));
  if (!news.length || fixes.length < 4) return <Items items={items} />;
  return (
    <>
      <Items items={news} />
      <details className="mt-3">
        <summary className="cursor-pointer text-sm font-medium text-brand-cyan hover:underline">
          {fixes.length} fixes
        </summary>
        <div className="mt-2">
          <Items items={fixes} />
        </div>
      </details>
    </>
  );
}

function Notes({ release }: { release: Entry }) {
  return (
    <div className="mt-4">
      {release.intro && <p className="mb-5 text-sm leading-relaxed text-text-muted">{inline(release.intro)}</p>}
      <div className="space-y-5">
        {release.sections.map((section) => (
          <div key={section.title}>
            <h4 className="mb-2 text-sm font-semibold text-brand-yellow">{section.title}</h4>
            <SectionItems items={section.items} />
          </div>
        ))}
      </div>
    </div>
  );
}

export default function Changelog() {
  const [latest, ...older] = RELEASES;
  return (
    <section id="changelog" className="py-24">
      <div className="mx-auto max-w-4xl px-6">
        <h2 className="mb-4 text-center text-3xl font-bold text-text-primary sm:text-4xl">Release notes</h2>
        <p className="mb-12 text-center text-text-muted">Everything that changed, release by release.</p>

        <div className="rounded-xl border border-border bg-bg-section p-6 sm:p-8">
          <div className="flex flex-wrap items-center gap-3">
            <h3 className="text-xl font-bold text-text-primary">v{latest.version}</h3>
            <span className="rounded-full bg-brand-cyan/15 px-2.5 py-0.5 text-xs font-semibold text-brand-cyan">
              latest
            </span>
            {latest.date && <span className="text-sm text-text-dim">{latest.date}</span>}
          </div>
          <Notes release={latest} />
        </div>

        <h3 className="mt-12 mb-4 text-lg font-semibold text-text-primary">Earlier releases</h3>
        <div className="space-y-3">
          {older.map((release) => (
            <details key={release.version} className="rounded-xl border border-border bg-bg-section px-6 py-4">
              <summary className="cursor-pointer">
                <span className="font-semibold text-text-primary">v{release.version}</span>
                {release.date && <span className="ml-3 text-sm text-text-dim">{release.date}</span>}
              </summary>
              <Notes release={release} />
            </details>
          ))}
        </div>
      </div>
    </section>
  );
}
