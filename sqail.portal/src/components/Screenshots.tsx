import { useState } from "react";
import { screenshot, thumbnail } from "../lib/screenshots";

interface Shot {
  name: string;
  label: string;
  caption: string;
}

const SHOTS: Shot[] = [
  { name: "editor", label: "Editor", caption: "The schema on the left, SQL in the middle, results below. The coloured line shows which connection you are on." },
  { name: "million-rows", label: "Big results", caption: "A million PostgreSQL rows in the grid, at the last one. You can scroll while they are still arriving." },
  { name: "completion", label: "Completion", caption: "After an alias, completion lists that table's columns with their types." },
  { name: "plan", label: "Plans", caption: "Explain analyze as a tree, with the most expensive steps highlighted. What it ran is rolled back." },
  { name: "assistant", label: "Assistant", caption: "Ask about your data. Every query the assistant runs is shown, and it can only read." },
  { name: "editing", label: "Edit data", caption: "A block pasted from a spreadsheet and one cell changed by hand. Nothing is saved yet." },
  { name: "review", label: "Review changes", caption: "The SQL behind your edits, before it runs in one transaction." },
  { name: "confirm", label: "Dangerous statements", caption: "A DELETE whose WHERE is commented out. sqail shows what it does, and where, before it runs." },
  { name: "designer", label: "Table designer", caption: "Change columns, indexes, keys and permissions, then review the statements." },
  { name: "schema", label: "Schema filter", caption: "One filter for tables, stored procedures, sequences and types." },
  { name: "import", label: "CSV import", caption: "The delimiter and encoding are detected, and you choose where each column goes." },
  { name: "palette", label: "Command palette", caption: "Every action and its shortcut, one Ctrl+Shift+P away." },
  { name: "light-theme", label: "Themes, pinned tabs", caption: "Catppuccin Latte, one of ten theme settings, with a pinned tab on its own row." },
  { name: "connection", label: "Connections", caption: "Test a connection before you save it, and mark production in red." },
];

export default function Screenshots() {
  const [active, setActive] = useState(0);
  const shot = SHOTS[active];

  return (
    <section id="screenshots" className="py-24">
      <div className="mx-auto max-w-6xl px-6">
        <div className="mb-12 text-center">
          <h2 className="mb-4 text-3xl font-bold text-text-primary sm:text-4xl">See it in action</h2>
          <p className="mx-auto max-w-2xl text-text-muted">
            sqail 1.5 with a demo webshop. The whole download is under 20 MB.
          </p>
        </div>

        <figure className="mb-6">
          <a
            href={screenshot(shot.name)}
            target="_blank"
            rel="noopener noreferrer"
            title="Open full size"
            className="block overflow-hidden rounded-2xl border border-border bg-bg-section shadow-2xl shadow-brand-cyan/5"
          >
            <img
              src={screenshot(shot.name)}
              alt={`${shot.label}: ${shot.caption}`}
              width={2560}
              height={1600}
              loading="lazy"
              className="h-auto w-full"
            />
          </a>
          <figcaption className="mt-4 min-h-10 text-center text-sm text-text-muted" aria-live="polite">
            {shot.caption}
          </figcaption>
        </figure>

        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4 lg:grid-cols-7">
          {SHOTS.map((s, idx) => (
            <button
              key={s.name}
              onClick={() => setActive(idx)}
              aria-pressed={idx === active}
              className={`overflow-hidden rounded-lg border text-left text-xs font-medium transition-colors ${
                idx === active
                  ? "border-brand-cyan bg-brand-cyan/10 text-brand-cyan"
                  : "border-border bg-bg-section text-text-muted hover:border-text-dim hover:text-text-primary"
              }`}
            >
              <img src={thumbnail(s.name)} alt="" width={480} height={300} loading="lazy" className="h-auto w-full" />
              <span className="block px-2 py-1.5">{s.label}</span>
            </button>
          ))}
        </div>
      </div>
    </section>
  );
}
