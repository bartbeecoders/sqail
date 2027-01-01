import { ArrowRight } from "lucide-react";
import { screenshot } from "../lib/screenshots";

/** The release this section is about; the full list is in the changelog. */
const VERSION = "1.5";

const HIGHLIGHTS = [
  {
    shot: "confirm",
    alt: "sqail asking before it runs a DELETE without a WHERE on a production connection",
    title: "A second look before it's too late",
    text: "An UPDATE or DELETE without WHERE, a TRUNCATE or a DROP now shows you the statement and the connection before it runs. A WHERE in a comment or a subquery doesn't count.",
    points: ["Mark a connection Confirm writes to be asked before anything that may write", "One setting switches the question off"],
  },
  {
    shot: "editing",
    alt: "Pasted and edited cells in the result grid, waiting for review",
    title: "Edit data like a spreadsheet",
    text: "Move through the result grid with the keyboard, type to start editing, and paste a block straight from Excel or LibreOffice. Rows are added where you need them, and you see the SQL before anything is saved.",
    points: ["Copies keep tabs, line breaks and quotes intact", "Edits join the transaction your tab has open"],
  },
  {
    shot: "assistant",
    alt: "The assistant answering a question with a table and a query",
    title: "An assistant that sees the plan",
    text: "The AI assistant can now read a query's estimated plan, and it gets the statement you are working on plus the last error. When a query fails, one click asks why.",
    points: [
      "Works with Claude Code or Grok, using your own sign-in",
      "New: use a model you deployed in Azure Foundry, with your API key",
      "Read-only, and stricter about it in this release",
    ],
  },
  {
    shot: "schema",
    alt: "The schema tree filtered on the word order",
    title: "Find anything in the schema",
    text: "The filter opens every match and stays fast with thousands of tables. Sequences, types, synonyms and triggers are in the tree now, and it reloads by itself after you change the schema.",
    points: ["Drag views and stored procedures into the editor", "Table-valued functions drag in as SELECT * FROM f()"],
  },
];

const MORE = [
  {
    title: "Exact exports",
    text: "Real dates in Excel, no lost digits, and a clear notice when a row limit cut the result short.",
  },
  {
    title: "Safer transactions",
    text: "A lost session never turns into an auto-commit, and Explain analyze leaves your open transaction alone.",
  },
  {
    title: "SQL Server, as you expect",
    text: "Stop works at once, even on a large result, and ends only the running batch. Messages and row counts arrive in order, and GO scripts carry on after an error.",
  },
  {
    title: "Your work is kept",
    text: "Settings and open tabs are written safely, files keep their encoding, and Ctrl+Z undoes one step at a time.",
  },
  {
    title: "Tabs that fit",
    text: "Tabs wrap onto extra rows instead of scrolling out of sight, and a double-click renames one.",
  },
  {
    title: "A quicker tree",
    text: "Click anywhere on a row, open a query with Ctrl+N, and script a SQL Server procedure as an ALTER.",
  },
  {
    title: "Keys and checks",
    text: "The table designer edits foreign keys, CHECK constraints and comments, and shows identity columns.",
  },
  {
    title: "Azure sign-in with MFA",
    text: "Sign in to Azure SQL on Microsoft's own page, and use strict encryption with SQL Server 2022.",
  },
];

export default function WhatsNew() {
  return (
    <section id="whats-new" className="bg-bg-section py-24">
      <div className="mx-auto max-w-6xl px-6">
        <div className="mb-16 text-center">
          <h2 className="mb-4 text-3xl font-bold text-text-primary sm:text-4xl">New in {VERSION}</h2>
          <p className="mx-auto max-w-2xl text-text-muted">
            A faster way to edit data, a better informed assistant, and dozens of fixes for the
            moments where an SQL editor has to be exactly right.
          </p>
        </div>

        <div className="space-y-16">
          {HIGHLIGHTS.map((h, idx) => (
            <div key={h.shot} className="grid items-center gap-8 lg:grid-cols-5 lg:gap-12">
              <a
                href={screenshot(h.shot)}
                target="_blank"
                rel="noopener noreferrer"
                title="Open full size"
                className={`block overflow-hidden rounded-xl border border-border shadow-xl shadow-brand-cyan/5 lg:col-span-3 ${
                  idx % 2 ? "lg:order-last" : ""
                }`}
              >
                <img
                  src={screenshot(h.shot)}
                  alt={h.alt}
                  width={2560}
                  height={1600}
                  loading="lazy"
                  className="h-auto w-full"
                />
              </a>
              <div className="lg:col-span-2">
                <h3 className="mb-3 text-2xl font-semibold text-text-primary">{h.title}</h3>
                <p className="mb-4 leading-relaxed text-text-muted">{h.text}</p>
                <ul className="list-disc space-y-1.5 pl-5 text-sm text-text-muted marker:text-brand-cyan">
                  {h.points.map((p) => (
                    <li key={p}>{p}</li>
                  ))}
                </ul>
              </div>
            </div>
          ))}
        </div>

        <div className="mt-16 grid gap-x-8 gap-y-6 sm:grid-cols-2 lg:grid-cols-4">
          {MORE.map((m) => (
            <div key={m.title} className="border-t border-border pt-4">
              <h3 className="mb-1 font-semibold text-text-primary">{m.title}</h3>
              <p className="text-sm leading-relaxed text-text-muted">{m.text}</p>
            </div>
          ))}
        </div>

        <p className="mt-12 text-center">
          <a href="#changelog" className="inline-flex items-center gap-2 font-medium text-brand-cyan hover:underline">
            Full release notes <ArrowRight size={16} />
          </a>
        </p>
      </div>
    </section>
  );
}
