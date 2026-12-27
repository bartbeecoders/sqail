import CHANGELOG from "../../../CHANGELOG.md?raw";

interface Section {
  title: string;
  items: string[];
}

export interface Entry {
  version: string;
  date: string;
  intro: string;
  sections: Section[];
}

/** The versions in the repository's CHANGELOG.md, "Unreleased" included. */
function parse(md: string): Entry[] {
  const entries: Entry[] = [];
  let entry: Entry | null = null;
  let section: Section | null = null;
  for (const line of md.split("\n")) {
    const h2 = line.match(/^## (\S+)(?: — (.*))?$/);
    if (h2) {
      entry = /^(\d|Unreleased$)/.test(h2[1]) ? { version: h2[1], date: h2[2] ?? "", intro: "", sections: [] } : null;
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

const ENTRIES = parse(CHANGELOG);

export const RELEASES = ENTRIES.filter((e) => e.version !== "Unreleased");

/** What main has beyond the last release; undefined right after a release. */
export const UNRELEASED = ENTRIES.find(
  (e) => e.version === "Unreleased" && e.sections.some((s) => s.items.length),
);
