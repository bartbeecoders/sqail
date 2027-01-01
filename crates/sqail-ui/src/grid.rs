//! The results area: result-set tabs, the virtualised grid, and messages.

use egui::{Align, Color32, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use sqail_client::proto::LogicalType;

use crate::editing::EditState;
use crate::results::{
    COPY_ROW_LIMIT, GridHit, Move, Pane, ResultSet, Run, Selection, Severity, fmt_duration,
    parse_tsv, selection_tsv_with,
};

#[derive(Default)]
pub struct GridOutput {
    pub cancel: bool,
    /// Stop waiting for a cancelled query that has not ended.
    pub stop_now: bool,
    /// Open the value viewer with (title, full text).
    pub view: Option<(String, String)>,
    /// Export: format, and whether to re-run the whole query (vs. the rows
    /// already loaded in the shown result).
    pub export: Option<(crate::transfer::Format, bool)>,
    /// Start editing the shown result.
    pub start_edit: bool,
    /// Open the review dialog for pending edits.
    pub review_edits: bool,
    /// Shown when a copy was cut short.
    pub copy_note: Option<String>,
    /// Switch multi-line rows on or off (a setting).
    pub toggle_multiline: bool,
    /// Ask the AI assistant about the failed run.
    pub ask_assistant: bool,
}

/// Longest text we lay out in a cell; the viewer shows the rest.
const CELL_PREVIEW: usize = 256;

/// What a click on [`stop_button`] asks for.
pub enum StopClick {
    Stop,
    /// Don't wait for the service any longer.
    Now,
}

/// The Stop button of a running query. Once pressed it shows that the query
/// is stopping; if that takes long, it offers to stop waiting.
pub fn stop_button(ui: &mut egui::Ui, run: &Run) -> Option<StopClick> {
    if run.stopping.is_none() {
        return ui
            .button("■ Stop")
            .on_hover_text("Cancel (Esc)")
            .clicked()
            .then_some(StopClick::Stop);
    }
    if !run.can_abandon() {
        ui.add_enabled(false, egui::Button::new("■ Stopping…"));
        return None;
    }
    ui.button("■ Stop now")
        .on_hover_text(
            "The server has not stopped the query yet. Stop waiting and close this tab's \
             session: an open transaction is rolled back and temp tables are lost.",
        )
        .clicked()
        .then_some(StopClick::Now)
}

/// `editable`: `Ok` if the shown result may be edited, else the reason.
/// `multiline`: wrap values and show their line breaks, rows growing to fit.
pub fn results_ui(
    ui: &mut egui::Ui,
    run: &mut Run,
    editable: Result<(), String>,
    multiline: bool,
) -> GridOutput {
    let mut out = GridOutput::default();

    ui.horizontal(|ui| {
        for (i, rs) in run.results.iter().enumerate() {
            let resp = if rs.truncated {
                // A capped result must not pass for the whole answer.
                let label = RichText::new(format!("Result {} ({}+)", i + 1, fmt_count(rs.len())))
                    .color(ui.visuals().warn_fg_color);
                ui.selectable_label(run.pane == Pane::Result(i), label)
                    .on_hover_text("Row limit reached: more rows exist. Raise it under Query → Row limit, or export the whole query.")
            } else {
                let label = format!("Result {} ({})", i + 1, fmt_count(rs.len()));
                ui.selectable_label(run.pane == Pane::Result(i), label)
            };
            if resp.clicked() {
                run.pane = Pane::Result(i);
                run.selection = None;
            }
        }
        if run.plan.is_some()
            && ui
                .selectable_label(run.pane == Pane::Plan, "Plan")
                .clicked()
        {
            run.pane = Pane::Plan;
        }
        let errors = run
            .messages
            .iter()
            .filter(|m| m.severity == Severity::Error)
            .count();
        let msg_label = if errors > 0 {
            RichText::new(format!("Messages ({})", run.messages.len()))
                .color(Color32::from_rgb(0xd6, 0x45, 0x45))
        } else {
            RichText::new(format!("Messages ({})", run.messages.len()))
        };
        if ui
            .selectable_label(run.pane == Pane::Messages, msg_label)
            .clicked()
        {
            run.pane = Pane::Messages;
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !run.running && !run.results.is_empty() {
                ui.menu_button("Export", |ui| {
                    for f in crate::transfer::Format::ALL {
                        if ui
                            .button(format!("Shown result as {}…", f.label()))
                            .clicked()
                        {
                            out.export = Some((f, false));
                            ui.close();
                        }
                    }
                    ui.separator();
                    ui.label(
                        RichText::new("Re-run the query and stream every row:")
                            .weak()
                            .small(),
                    );
                    for f in crate::transfer::Format::ALL {
                        if ui
                            .button(format!("Whole query to {}…", f.label()))
                            .clicked()
                        {
                            out.export = Some((f, true));
                            ui.close();
                        }
                    }
                });
            }
            let text = if run.running {
                match stop_button(ui, run) {
                    Some(StopClick::Stop) => out.cancel = true,
                    Some(StopClick::Now) => out.stop_now = true,
                    None => {}
                }
                ui.spinner();
                let (what, since) = match run.stopping {
                    Some(at) => ("Stopping", at.elapsed()),
                    None => ("Running", run.elapsed()),
                };
                RichText::new(format!(
                    "{what}… {} · {} rows",
                    fmt_duration(since),
                    fmt_count(run.total_rows())
                ))
            } else {
                let status = if run.cancelled {
                    "Cancelled"
                } else if run.failed {
                    "Failed"
                } else {
                    "Done"
                };
                if run.failed
                    && !run.cancelled
                    && ui
                        .button("Ask assistant")
                        .on_hover_text("Ask the AI assistant why this failed and how to fix it")
                        .clicked()
                {
                    out.ask_assistant = true;
                }
                RichText::new(format!(
                    "{status} · {} rows · {}",
                    fmt_count(run.total_rows()),
                    fmt_duration(run.elapsed())
                ))
                .weak()
            };
            // In a narrow pane the status gives way to the result tabs.
            if ui.available_width() > 60.0 {
                ui.add(egui::Label::new(text).truncate());
            }
        });
    });
    ui.separator();

    if let Pane::Result(i) = run.pane
        && !run.running
    {
        edit_toolbar(ui, run, i, editable, &mut out);
    }

    match run.pane {
        Pane::Messages => messages_ui(ui, run),
        Pane::Plan => match &run.plan {
            Some(plan) => plan_ui(ui, plan),
            None if run.running => {
                ui.spinner();
            }
            None => messages_ui(ui, run),
        },
        Pane::Result(i) if i < run.results.len() => {
            let generation = run.generation;
            let Run {
                results,
                selection,
                edit,
                ..
            } = run;
            let edit = edit.as_mut().filter(|(ri, _)| *ri == i).map(|(_, e)| e);
            grid_ui(
                ui,
                &mut results[i],
                selection,
                edit,
                (generation, i),
                multiline,
                &mut out,
            );
        }
        Pane::Result(_) => {}
    }
    out
}

fn edit_toolbar(
    ui: &mut egui::Ui,
    run: &mut Run,
    i: usize,
    editable: Result<(), String>,
    out: &mut GridOutput,
) {
    let editing = run.edit.as_ref().is_some_and(|(ri, _)| *ri == i);
    ui.horizontal_wrapped(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        if !editing {
            let resp = ui.add_enabled(editable.is_ok(), egui::Button::new("✏ Edit data"));
            let resp = match &editable {
                Ok(()) => resp.on_hover_text("Edit, add and delete rows of this table"),
                Err(why) => resp.on_disabled_hover_text(why.as_str()),
            };
            if resp.clicked() {
                out.start_edit = true;
            }
            if let Some(s) = &run.edit_status {
                ui.label(RichText::new(s).weak());
            }
            return;
        }
        let ncols = run.results[i].columns.len();
        let Some((_, e)) = run.edit.as_mut() else {
            return;
        };
        let pending = e.pending();
        ui.label(RichText::new(format!("Editing {}", e.table)).strong());
        if ui.button("+ Row").clicked() {
            e.inserted.push(vec![None; ncols]);
        }
        if ui
            .add_enabled(run.selection.is_some(), egui::Button::new("Delete rows"))
            .on_hover_text("Delete the selected rows")
            .clicked()
            && let Some(sel) = run.selection
        {
            let rs = &run.results[i];
            for pos in sel.rows().filter(|&p| p < rs.len()) {
                e.deleted.insert(rs.row_index(pos));
            }
        }
        if ui
            .add_enabled(pending > 0, egui::Button::new("Revert"))
            .clicked()
        {
            e.changes.clear();
            e.deleted.clear();
            e.inserted.clear();
            e.editing = None;
        }
        if ui
            .add_enabled(
                pending > 0,
                egui::Button::new(RichText::new(format!("Review & apply ({pending})")).strong()),
            )
            .clicked()
        {
            out.review_edits = true;
        }
        if ui
            .add_enabled(pending == 0, egui::Button::new("Done"))
            .on_disabled_hover_text("Apply or revert the pending changes first")
            .clicked()
        {
            run.edit = None;
        }
        ui.label(
            RichText::new("Double-click or F2 to edit a cell · right-click for NULL / delete")
                .weak()
                .small(),
        );
    });
}

fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn plan_ui(ui: &mut egui::Ui, plan: &sqail_client::proto::Plan) {
    let raw_id = ui.scope_id().with("plan_raw");
    let mut raw = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(raw_id).unwrap_or(false));
    ui.horizontal(|ui| {
        if plan.analyzed {
            ui.label(RichText::new("Actual plan (the statement ran and was rolled back)").weak());
        } else {
            ui.label(RichText::new("Estimated plan").weak());
        }
        if ui.checkbox(&mut raw, "Raw").changed() {
            ui.ctx().data_mut(|d| d.insert_temp(raw_id, raw));
        }
    });
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if raw {
                ui.add(egui::Label::new(RichText::new(&plan.raw).monospace()).selectable(true));
                return;
            }
            for (i, root) in plan.roots.iter().enumerate() {
                let total = root.cost.filter(|c| *c > 0.0);
                plan_node(ui, root, total, &mut vec![i]);
            }
        });
}

/// Cost spent in this operator alone (its subtree minus its children).
fn self_cost(n: &sqail_client::proto::PlanNode) -> Option<f64> {
    let own = n.cost?;
    let children: f64 = n.children.iter().filter_map(|c| c.cost).sum();
    Some((own - children).max(0.0))
}

fn fmt_num(v: f64) -> String {
    if v >= 1000.0 {
        fmt_count(v.round() as usize)
    } else if v.fract() == 0.0 {
        format!("{v}")
    } else {
        format!("{v:.2}")
    }
}

fn plan_node(
    ui: &mut egui::Ui,
    n: &sqail_client::proto::PlanNode,
    total: Option<f64>,
    path: &mut Vec<usize>,
) {
    let share = match (self_cost(n), total) {
        (Some(c), Some(t)) => Some(c / t),
        _ => None,
    };
    let hot = share.map_or(Color32::TRANSPARENT, |s| {
        if s > 0.4 {
            Color32::from_rgb(0xd6, 0x45, 0x45)
        } else if s > 0.15 {
            Color32::from_rgb(0xe6, 0xa2, 0x3c)
        } else {
            ui.visuals().weak_text_color()
        }
    });
    let mut header = RichText::new(&n.label).strong();
    if share.is_some_and(|s| s > 0.15) {
        header = header.color(hot);
    }
    let mut stats = Vec::new();
    if let Some(o) = &n.object {
        stats.push(o.clone());
    }
    if let Some(c) = n.cost {
        stats.push(match share {
            Some(s) => format!("cost {} ({:.0}% here)", fmt_num(c), s * 100.0),
            None => format!("cost {}", fmt_num(c)),
        });
    }
    if let Some(r) = n.rows {
        stats.push(format!("est. {} rows", fmt_num(r)));
    }
    if let Some(r) = n.actual_rows {
        stats.push(format!("actual {} rows", fmt_num(r)));
    }
    if let Some(ms) = n.actual_ms {
        stats.push(format!("{ms:.2} ms"));
    }
    let hover = n
        .props
        .iter()
        .map(|p| format!("{}: {}", p.key, p.value))
        .collect::<Vec<_>>()
        .join("\n");
    let line = |ui: &mut egui::Ui| {
        ui.horizontal(|ui| {
            if let Some(s) = share {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 8.0), Sense::hover());
                ui.painter()
                    .rect_filled(rect, 2.0, ui.visuals().faint_bg_color);
                let mut fill = rect;
                fill.set_width(rect.width() * s.clamp(0.0, 1.0) as f32);
                ui.painter().rect_filled(fill, 2.0, hot);
            }
            ui.label(header.clone());
            ui.label(RichText::new(stats.join(" · ")).weak());
        })
        .response
    };
    if n.children.is_empty() {
        let r = ui
            .indent(egui::Id::unique(("plan", path.clone())), |ui| line(ui))
            .inner;
        if !hover.is_empty() {
            r.on_hover_text(&hover);
        }
        return;
    }
    let resp = egui::CollapsingHeader::new(
        RichText::new(format!("{}  {}", n.label, stats.join(" · "))).color(
            if share.is_some_and(|s| s > 0.15) {
                hot
            } else {
                ui.visuals().text_color()
            },
        ),
    )
    .id_salt(("plan", path.clone()))
    .default_open(true)
    .show(ui, |ui| {
        for (i, c) in n.children.iter().enumerate() {
            path.push(i);
            plan_node(ui, c, total, path);
            path.pop();
        }
    });
    if !hover.is_empty() {
        resp.header_response.on_hover_text(hover);
    }
}

fn messages_ui(ui: &mut egui::Ui, run: &Run) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.label(RichText::new(&run.sql).monospace().weak())
                .on_hover_text("The SQL that ran");
            ui.add_space(4.0);
            for m in &run.messages {
                let color = match m.severity {
                    Severity::Error => Color32::from_rgb(0xd6, 0x45, 0x45),
                    Severity::Warning => Color32::from_rgb(0xe6, 0xa2, 0x3c),
                    Severity::Info => ui.visuals().text_color(),
                };
                ui.add(
                    egui::Label::new(RichText::new(&m.text).monospace().color(color))
                        .selectable(true),
                );
            }
        });
}

fn is_numeric(l: LogicalType) -> bool {
    matches!(
        l,
        LogicalType::Int | LogicalType::Float | LogicalType::Decimal
    )
}

fn preview(s: &str) -> String {
    let line = s.lines().next().unwrap_or("");
    let mut p: String = line.chars().take(CELL_PREVIEW).collect();
    if p.len() < s.len() {
        p.push('…');
    }
    p
}

/// Rows measured for a result's starting column widths.
const WIDTH_SAMPLE: usize = 1000;
/// Widest starting column, in characters. Longer values are cut; hovering
/// shows them, and auto-fit widens the column.
const START_CHARS: usize = 80;
/// Rows auto-fit measures.
const FIT_SAMPLE: usize = 20_000;
const MIN_COL_W: f32 = 56.0;
/// Longest text a cell's tooltip shows.
const TOOLTIP_CHARS: usize = 2000;
const TOOLTIP_LINES: usize = 40;

/// What a column's header needs: the name plus the sort arrow.
fn header_chars(col: &sqail_client::proto::Column) -> usize {
    col.name.chars().count() + 4
}

/// Widest first line of column `c` in `rows`, in characters, at most `cap`.
fn measure(rs: &ResultSet, c: usize, rows: std::ops::Range<usize>, cap: usize) -> usize {
    let logical = rs.columns[c].logical;
    rows.map(|r| {
        let cell = &rs.raw_row(r)[c];
        if cell.is_null() {
            return 4;
        }
        let text = cell.display(logical);
        text.lines().next().unwrap_or("").chars().take(cap).count()
    })
    .max()
    .unwrap_or(0)
}

/// Points for a column `chars` characters wide.
fn chars_to_w(chars: usize, char_w: f32) -> f32 {
    (chars as f32 * char_w + 20.0).max(MIN_COL_W)
}

/// Measure the rows that arrived since the last frame (up to
/// [`WIDTH_SAMPLE`]). Done once per row, not every frame. If later rows widen
/// a column that is already shown, the table restarts from the wider widths.
fn update_widths(rs: &mut ResultSet, char_w: f32) {
    let n = rs.columns.len();
    if rs.widths.chars.len() != n {
        rs.widths = crate::results::ColumnWidths {
            chars: rs.columns.iter().map(header_chars).collect(),
            ..Default::default()
        };
    }
    let want = rs.len().min(WIDTH_SAMPLE);
    let from = rs.widths.sampled;
    if from >= want {
        return;
    }
    let measured: Vec<usize> = (0..n)
        .map(|c| measure(rs, c, from..want, START_CHARS))
        .collect();
    let w = &mut rs.widths;
    w.sampled = want;
    let mut grew = false;
    for (have, m) in w.chars.iter_mut().zip(measured) {
        if m > *have {
            *have = m;
            grew = true;
        }
    }
    if grew && w.shown.len() == n {
        let start: Vec<f32> = w
            .chars
            .iter()
            .zip(&w.shown)
            .map(|(ch, shown)| chars_to_w(*ch, char_w).max(*shown))
            .collect();
        w.initial = Some(start);
        w.reset = true;
    }
}

/// The widths a new table starts from.
fn start_widths(rs: &ResultSet, char_w: f32) -> Vec<f32> {
    match &rs.widths.initial {
        Some(w) if w.len() == rs.columns.len() => w.clone(),
        _ => rs
            .widths
            .chars
            .iter()
            .map(|c| chars_to_w(*c, char_w))
            .collect(),
    }
}

/// Widen (or narrow) columns to fit their header and values.
fn auto_fit(rs: &mut ResultSet, cols: std::ops::Range<usize>, char_w: f32) {
    let n = rs.columns.len();
    // Other columns keep the width they have now.
    let mut w: Vec<f32> = if rs.widths.shown.len() == n {
        rs.widths.shown.clone()
    } else {
        start_widths(rs, char_w)
    };
    let rows = rs.len().min(FIT_SAMPLE);
    for c in cols {
        let chars = measure(rs, c, 0..rows, CELL_PREVIEW + 1).max(header_chars(&rs.columns[c]));
        w[c] = chars_to_w(chars, char_w);
    }
    rs.widths.initial = Some(w);
    rs.widths.reset = true;
}

/// Whether a cell's text does not fit its cell, so it is cut off.
fn cut_off(ctx: &egui::Context, value: &str, font: &egui::FontId, width: f32) -> bool {
    if value.contains('\n') || value.chars().nth(CELL_PREVIEW).is_some() {
        return true;
    }
    let text_w = ctx.fonts_mut(|f| {
        f.layout_no_wrap(value.to_string(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
    });
    text_w > width - 2.0
}

/// A cell's tooltip: the value, cut at a sane length.
fn tooltip_text(value: &str) -> String {
    let head: String = value.chars().take(TOOLTIP_CHARS).collect();
    let cut = head.len() < value.len() || head.lines().nth(TOOLTIP_LINES).is_some();
    let mut out = head
        .lines()
        .take(TOOLTIP_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    if cut {
        out.push_str("…\n\n(Right-click → View value shows all of it.)");
    }
    out
}

/// Most lines a row shows with multi-line rows on.
const MAX_LINES: usize = 10;
/// Most characters of a value a multi-line cell lays out.
const WRAP_CHARS: usize = 4000;

/// Height of a row of `lines` text lines.
fn row_height(lines: u8, row_h: f32, line_h: f32) -> f32 {
    row_h + f32::from(lines.max(1) - 1) * line_h
}

/// The row a grid position's line count is kept under: original rows by
/// their index in the result (so sorting keeps it), new rows after them.
fn line_key(rs: &ResultSet, pos: usize) -> usize {
    match row_ref(rs, pos) {
        RowRef::Existing(r) => r,
        RowRef::New(i) => rs.len() + i,
    }
}

/// A value wrapped to the cell's width, line breaks kept, at most
/// [`MAX_LINES`] lines; and whether it was cut off.
fn wrapped_galley(
    ui: &egui::Ui,
    value: &str,
    deleted: bool,
) -> (std::sync::Arc<egui::Galley>, bool) {
    let mut text: String = value.chars().take(WRAP_CHARS).collect();
    let capped = text.len() < value.len();
    // A trailing line break would only add an empty line.
    while text.ends_with(['\n', '\r']) {
        text.pop();
    }
    let mut rich = RichText::new(text).monospace();
    if deleted {
        rich = rich.strikethrough();
    }
    let mut job = egui::text::LayoutJob::default();
    rich.append_to(
        &mut job,
        ui.style(),
        egui::FontSelection::Default,
        Align::Min,
    );
    job.wrap = egui::text::TextWrapping {
        max_width: ui.available_width(),
        max_rows: MAX_LINES,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let cut = capped || galley.elided;
    (galley, cut)
}

/// Right-click actions on a cell.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CellAction {
    Copy,
    CopyHeaders,
    CopyRow,
    CopyColumn,
    CopyTable,
    View,
    SetNull,
    SetDefault,
    DeleteRow,
    RestoreRow,
}

/// What a grid position shows while editing: an original row (by index into
/// `rs.raw_row`) or a new row (by index into `inserted`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowRef {
    Existing(usize),
    New(usize),
}

fn row_ref(rs: &ResultSet, pos: usize) -> RowRef {
    if pos < rs.len() {
        RowRef::Existing(rs.row_index(pos))
    } else {
        RowRef::New(pos - rs.len())
    }
}

/// The text a cell shows, honouring pending edits. `None` = NULL.
fn cell_text(
    rs: &ResultSet,
    edit: Option<&EditState>,
    pos: usize,
    c: usize,
) -> (Option<String>, bool) {
    let logical = rs.columns[c].logical;
    match (row_ref(rs, pos), edit) {
        (RowRef::Existing(r), Some(e)) if e.changes.get(&r).is_some_and(|m| m.contains_key(&c)) => {
            (e.changes[&r][&c].clone(), true)
        }
        (RowRef::Existing(r), _) => {
            let cell = &rs.raw_row(r)[c];
            (
                (!cell.is_null()).then(|| cell.display(logical).into_owned()),
                false,
            )
        }
        (RowRef::New(i), Some(e)) => match &e.inserted[i][c] {
            Some(v) => (v.clone(), true),
            None => (Some("DEFAULT".into()), false),
        },
        (RowRef::New(_), None) => (None, false),
    }
}

fn grid_ui(
    ui: &mut egui::Ui,
    rs: &mut ResultSet,
    selection: &mut Option<Selection>,
    mut edit: Option<&mut EditState>,
    salt: (u64, usize),
    multiline: bool,
    out: &mut GridOutput,
) {
    if rs.columns.is_empty() {
        ui.label(RichText::new("(no columns)").weak());
        return;
    }
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let char_w = ui.fonts_mut(|f| f.glyph_width(&mono, '0'));
    let line_h = ui.fonts_mut(|f| f.row_height(&mono));
    let row_h = line_h + 6.0;

    // Starting widths from the header and the first rows, measured once.
    update_widths(rs, char_w);
    let widths = start_widths(rs, char_w);
    // Multi-line rows: measurements hold for one set of column widths (and
    // font). Wait for a resize drag to end, so rows don't collapse meanwhile.
    if multiline && !ui.input(|i| i.pointer.any_down()) {
        let mut key = rs.widths.shown.clone();
        key.push(char_w);
        rs.lines.invalidate_unless(&key);
    }
    // Lines measured this frame: (row key, lines).
    let mut measured: Vec<(usize, u8)> = Vec::new();
    let mut toggle_multiline = false;
    // Auto-fit requests: Some(c) = one column, None = all of them.
    let mut fit: Option<Option<usize>> = None;
    let total_rows = rs.len() + edit.as_ref().map_or(0, |e| e.inserted.len());
    let num_w = (total_rows.max(1).to_string().len() as f32) * char_w + 16.0;

    // Keyboard copy when the grid has focus (not while typing in a cell).
    // Clicking a cell, row, column or the corner requests this focus, so
    // Ctrl+C is not taken by the SQL editor.
    let grid_focus = ui.scope_id().with(("grid-focus", salt));
    // A real widget, so egui keeps the focus (it drops an id no widget
    // registered) and AccessKit has a node for it. It ignores clicks and
    // sits behind the cells, which are added afterwards.
    ui.interact(ui.max_rect(), grid_focus, Sense::focusable_noninteractive())
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Result grid"));
    let grid_active = ui.memory(|m| m.has_focus(grid_focus));
    let typing = edit.as_ref().is_some_and(|e| e.editing.is_some());
    if grid_active && !typing {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
            *selection = Some(Selection::click(
                None,
                GridHit::Table,
                false,
                total_rows,
                rs.columns.len(),
            ));
        }
        if let Some(sel) = selection.as_ref()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
        {
            // Ctrl+Shift+C arrives as a copy event with Shift still held.
            let headers = ui.input(|i| i.modifiers.shift);
            copy_selection(ui, rs, edit.as_deref(), sel, headers, out);
        }
    }

    // Keyboard navigation while the grid has focus (#169). The focus lock
    // keeps the arrow keys (and, while editing data, Tab) in the grid
    // instead of letting egui move the focus to another widget.
    let in_edit = edit.is_some();
    let mut scroll_to_focus = false;
    // Editing data: text typed into the selected cell, and a paste.
    let mut typed: Option<String> = None;
    let mut paste: Option<String> = None;
    if grid_active && !typing && total_rows > 0 {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                grid_focus,
                egui::EventFilter {
                    tab: in_edit,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: false,
                },
            );
        });
        // Rows in view, less the header and a partly shown row.
        let page = ((ui.available_height() / row_h) as usize)
            .saturating_sub(2)
            .max(1);
        if let Some((mv, extend)) = ui.input_mut(|i| nav_key(i, in_edit)) {
            *selection = Some(Selection::moved(
                *selection,
                mv,
                extend,
                total_rows,
                rs.columns.len(),
                page,
            ));
            scroll_to_focus = true;
        }
        if in_edit {
            ui.input(|i| {
                for e in &i.events {
                    match e {
                        egui::Event::Text(t) if !i.modifiers.command => {
                            typed.get_or_insert_with(String::new).push_str(t);
                        }
                        egui::Event::Paste(t) => paste = Some(t.clone()),
                        _ => {}
                    }
                }
            });
        }
    }

    let mut clicked_sort = None;
    let mut clicked_col: Option<(usize, bool)> = None;
    let mut clicked_row: Option<(usize, bool)> = None;
    let mut select_all = false;
    let mut clicked_cell: Option<(usize, usize, bool)> = None;
    let mut dbl_cell = None;
    // F2 or Enter edits the selected cell, like a spreadsheet.
    if grid_active
        && !typing
        && edit.is_some()
        && let Some(sel) = selection.as_ref()
        && sel.focus.0 < total_rows
        && ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::F2)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
        })
    {
        dbl_cell = Some(sel.focus);
    }
    let mut ctx_action: Option<(CellAction, usize, usize)> = None;
    // Inline editor result: (Some(text) = commit, None = cancel; the key
    // that also moves to another cell: Enter, Tab or Shift+Tab).
    let mut finished_edit: Option<(Option<String>, Option<Move>)> = None;
    // The cell to scroll into view (sideways too) this frame.
    let scroll_cell = if scroll_to_focus {
        selection.map(|s| s.focus)
    } else {
        None
    };
    let sel_fill = ui.visuals().selection.bg_fill;
    let null_color = ui.visuals().weak_text_color();
    let changed_fill = Color32::from_rgba_unmultiplied(0xe6, 0xa2, 0x3c, 50);
    let new_fill = Color32::from_rgba_unmultiplied(0x3c, 0xb3, 0x71, 40);
    let deleted_fill = Color32::from_rgba_unmultiplied(0xd6, 0x45, 0x45, 45);

    // Column widths as shown this frame, for auto-fit to keep the others.
    let mut shown = Vec::with_capacity(rs.columns.len());

    // egui_extras tables only scroll vertically; wide results scroll sideways here.
    egui::ScrollArea::horizontal()
        .id_salt(("grid-h", salt))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Double-clicking a column's right border fits it. egui_extras
            // has this built in, but looks for the border under another id
            // when the table has an id salt, and measures the clipped (cut)
            // text; so look up the border ourselves (same id as egui_extras
            // gives it) and measure the values.
            let state_id = ui.scope_id().with(egui::IdSalt::new(salt));
            for c in 0..rs.columns.len() {
                let border = state_id.with("resize_column").with(c + 1);
                if ui
                    .ctx()
                    .read_response(border)
                    .is_some_and(|r| r.double_clicked())
                {
                    fit = Some(Some(c));
                }
            }
            let reset = std::mem::take(&mut rs.widths.reset);
            let mut table = TableBuilder::new(ui)
                .id_salt(salt)
                .striped(true)
                .resizable(true)
                .sense(Sense::click())
                .auto_shrink([false, false])
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(num_w));
            if reset {
                table.reset();
            }
            if let Some((r, _)) = scroll_cell {
                table = table.scroll_to_row(r, None);
            }
            for w in &widths {
                table = table.column(
                    Column::initial(*w)
                        .at_least(40.0)
                        .clip(true)
                        .resizable(true),
                );
            }
            table
                .header(row_h, |mut header| {
                    header.col(|ui| {
                        if selection.as_ref().is_some_and(|s| {
                            covers_rows(s, total_rows) && covers_cols(s, rs.columns.len())
                        }) {
                            ui.painter().rect_filled(ui.max_rect(), 0.0, sel_fill);
                        }
                        let resp = ui
                            .add_sized(
                                ui.available_size(),
                                egui::Label::new(RichText::new("#").weak())
                                    .sense(Sense::CLICK)
                                    .selectable(false),
                            )
                            .on_hover_text("Select the whole table (Ctrl+A)");
                        if resp.clicked() {
                            select_all = true;
                        }
                    });
                    for (c, col) in rs.columns.iter().enumerate() {
                        header.col(|ui| {
                            // The cell's rect is the column's width (the
                            // response's rect is not: the right-to-left
                            // layout below reaches past the cell).
                            shown.push(ui.max_rect().width());
                            if selection
                                .as_ref()
                                .is_some_and(|s| covers_rows(s, total_rows) && s.cols().contains(&c))
                            {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, sel_fill);
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (glyph, hot) = match rs.sort {
                                    Some((sc, true)) if sc == c => ("▲", true),
                                    Some((sc, false)) if sc == c => ("▼", true),
                                    _ => ("▲▼", false),
                                };
                                let mut arrow = RichText::new(glyph);
                                if !hot {
                                    arrow = arrow.weak();
                                }
                                let sort = ui
                                    .add_enabled(
                                        rs.complete,
                                        egui::Button::new(arrow).frame(false),
                                    )
                                    .on_hover_text(if rs.complete {
                                        "Sort"
                                    } else {
                                        "Sort once the result has finished loading"
                                    });
                                if sort.clicked() {
                                    clicked_sort = Some(c);
                                }
                                let read_only = edit.as_ref().and_then(|e| e.read_only_reason(c));
                                let mut name = RichText::new(col.name.as_str()).strong();
                                if read_only.is_some() {
                                    name = name.weak();
                                }
                                let resp = ui
                                    .add_sized(
                                        ui.available_size(),
                                        egui::Label::new(name)
                                            .sense(Sense::CLICK)
                                            .truncate()
                                            .selectable(false),
                                    )
                                    .on_hover_text(format!(
                                        "{} · {}{}\nClick to select this column. Shift+click extends. The arrow sorts.\nDouble-click the column's right border to fit its values.",
                                        col.name,
                                        col.type_name,
                                        read_only
                                            .map(|why| format!(" · read-only ({why})"))
                                            .unwrap_or_default()
                                    ));
                                if resp.clicked() {
                                    clicked_col = Some((c, ui.input(|i| i.modifiers.shift)));
                                }
                                resp.context_menu(|ui| {
                                    if ui.button("Auto-fit column").clicked() {
                                        fit = Some(Some(c));
                                        ui.close();
                                    }
                                    if ui.button("Auto-fit all columns").clicked() {
                                        fit = Some(None);
                                        ui.close();
                                    }
                                    let mut on = multiline;
                                    if ui.checkbox(&mut on, "Multi-line rows").clicked() {
                                        toggle_multiline = true;
                                        ui.close();
                                    }
                                });
                            });
                        });
                    }
                })
                .body(|body| {
                    let add_row = |mut row: egui_extras::TableRow<'_, '_>| {
                        let pos = row.index();
                        let mut row_lines = 1u8;
                        let rref = row_ref(rs, pos);
                        let deleted = matches!((rref, edit.as_deref()), (RowRef::Existing(r), Some(e)) if e.deleted.contains(&r));
                        let is_new = matches!(rref, RowRef::New(_));
                        let mut row_shift = None;
                        let (_, row_num) = row.col(|ui| {
                            if selection.as_ref().is_some_and(|s| {
                                covers_cols(s, rs.columns.len()) && s.rows().contains(&pos)
                            }) {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, sel_fill);
                            }
                            let label = if is_new {
                                "+".to_string()
                            } else {
                                (pos + 1).to_string()
                            };
                            // The number fills the gutter and takes the click. A plain
                            // label is selectable, so it would swallow the click instead.
                            let resp = ui
                                .add_sized(
                                    ui.available_size(),
                                    egui::Label::new(RichText::new(label).weak().monospace())
                                        .sense(Sense::CLICK)
                                        .selectable(false),
                                )
                                .on_hover_text("Select this row. Shift+click extends.");
                            if resp.clicked() {
                                row_shift = Some(resp.ctx.input(|i| i.modifiers.shift));
                            }
                        });
                        if row_num.clicked() {
                            row_shift = Some(row_num.ctx.input(|i| i.modifiers.shift));
                        }
                        if let Some(shift) = row_shift {
                            clicked_row = Some((pos, shift));
                        }
                        for c in 0..rs.columns.len() {
                            let logical = rs.columns[c].logical;
                            let selected = selection.as_ref().is_some_and(|s| s.contains(pos, c));
                            let (value, changed) = cell_text(rs, edit.as_deref(), pos, c);
                            let editing_here = edit
                                .as_ref()
                                .and_then(|e| e.editing.as_ref())
                                .is_some_and(|(p, col, _)| *p == pos && *col == c);
                            // Multi-line cells: (lines, cut off).
                            let mut wrapped: Option<(u8, bool)> = None;
                            let (_, resp) = row.col(|ui| {
                                let fill = if deleted {
                                    Some(deleted_fill)
                                } else if selected {
                                    Some(sel_fill)
                                } else if changed {
                                    Some(changed_fill)
                                } else if is_new {
                                    Some(new_fill)
                                } else {
                                    None
                                };
                                if let Some(f) = fill {
                                    ui.painter().rect_filled(ui.max_rect(), 0.0, f);
                                }
                                if scroll_cell == Some((pos, c)) {
                                    ui.scroll_to_rect(ui.max_rect(), None);
                                }
                                if editing_here && let Some(e) = edit.as_deref_mut() {
                                    let focus = std::mem::take(&mut e.focus_editor);
                                    let Some((_, _, buf)) = e.editing.as_mut() else { return };
                                    // Tab stays in the editor: it commits and moves on.
                                    let r = ui.add(egui::TextEdit::singleline(buf).font(mono.clone()).desired_width(f32::INFINITY).lock_focus(true));
                                    crate::theme::name_widget(&r, "Cell value");
                                    e.edit_dirty |= r.changed();
                                    if focus {
                                        r.request_focus();
                                    }
                                    // A single-line editor gives up the focus on Enter itself.
                                    let active = r.has_focus() || r.lost_focus();
                                    let key = ui.input_mut(|i| {
                                        if !active {
                                            None
                                        } else if i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab) {
                                            Some(Move::Prev)
                                        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
                                            Some(Move::Next)
                                        } else if i.key_pressed(egui::Key::Enter) {
                                            Some(Move::Down)
                                        } else {
                                            None
                                        }
                                    });
                                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                        finished_edit = Some((None, None));
                                    } else if key.is_some() {
                                        finished_edit = Some((Some(buf.clone()), key));
                                    } else if r.lost_focus() {
                                        finished_edit = Some((Some(buf.clone()), None));
                                    }
                                    return;
                                }
                                if multiline
                                    && let Some(v) = &value
                                    && !(is_new && !changed)
                                    && !is_numeric(logical)
                                {
                                    let (galley, cut) = wrapped_galley(ui, v, deleted);
                                    wrapped = Some((galley.rows.len().clamp(1, MAX_LINES) as u8, cut));
                                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                        ui.add(egui::Label::new(galley).selectable(false));
                                    });
                                    return;
                                }
                                let text = match &value {
                                    None => RichText::new("NULL").italics().color(null_color),
                                    Some(v) if is_new && !changed => RichText::new(v).italics().color(null_color),
                                    Some(v) => {
                                        let t = RichText::new(preview(v)).monospace();
                                        if deleted { t.strikethrough() } else { t }
                                    }
                                };
                                // The cell shows the whole value on hover (below).
                                let label = egui::Label::new(text)
                                    .truncate()
                                    .show_tooltip_when_elided(false)
                                    .selectable(false);
                                if is_numeric(logical) && value.is_some() && !(is_new && !changed) {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.add(label);
                                    });
                                } else {
                                    ui.add(label);
                                }
                            });
                            if let Some((n, _)) = wrapped {
                                row_lines = row_lines.max(n);
                            }
                            // A cut-off value shows in full (up to a limit) on hover.
                            let resp = match &value {
                                Some(v)
                                    if resp.hovered()
                                        && !editing_here
                                        && wrapped.map_or_else(
                                            || cut_off(&resp.ctx, v, &mono, resp.rect.width()),
                                            |(_, cut)| cut,
                                        ) =>
                                {
                                    let tip = tooltip_text(v);
                                    resp.on_hover_ui(|ui| {
                                        ui.set_max_width(640.0);
                                        ui.add(egui::Label::new(RichText::new(tip).monospace()).wrap());
                                    })
                                }
                                _ => resp,
                            };
                            if resp.clicked() {
                                let shift = resp.ctx.input(|i| i.modifiers.shift);
                                clicked_cell = Some((pos, c, shift));
                            }
                            if resp.double_clicked() {
                                dbl_cell = Some((pos, c));
                            }
                            let editable = edit.as_ref().is_some_and(|e| e.editable(c)) && !deleted;
                            let in_edit = edit.is_some();
                            resp.context_menu(|ui| {
                                let mut item = |ui: &mut egui::Ui, label: &str, a: CellAction| {
                                    if ui.button(label).clicked() {
                                        ctx_action = Some((a, pos, c));
                                        ui.close();
                                    }
                                };
                                item(ui, "Copy", CellAction::Copy);
                                item(ui, "Copy with headers", CellAction::CopyHeaders);
                                item(ui, "Copy row", CellAction::CopyRow);
                                item(ui, "Copy column", CellAction::CopyColumn);
                                item(ui, "Copy table", CellAction::CopyTable);
                                item(ui, "View value", CellAction::View);
                                let mut on = multiline;
                                if ui.checkbox(&mut on, "Multi-line rows").clicked() {
                                    toggle_multiline = true;
                                    ui.close();
                                }
                                if in_edit {
                                    ui.separator();
                                    if editable {
                                        item(ui, "Set NULL", CellAction::SetNull);
                                    }
                                    if is_new && editable {
                                        item(ui, "Set DEFAULT", CellAction::SetDefault);
                                    }
                                    if deleted {
                                        item(ui, "Restore row", CellAction::RestoreRow);
                                    } else {
                                        item(ui, "Delete row", CellAction::DeleteRow);
                                    }
                                }
                            });
                        }
                        if multiline {
                            measured.push((line_key(rs, pos), row_lines));
                        }
                    };
                    // Rows of different heights cost a pass over every row's
                    // (cached) height each frame; only pay for it when some
                    // shown row needed more than one line.
                    if multiline && rs.lines.any_tall() {
                        let heights = (0..total_rows)
                            .map(|pos| row_height(rs.lines.get(line_key(rs, pos)), row_h, line_h));
                        body.heterogeneous_rows(heights, add_row);
                    } else {
                        body.rows(row_h, total_rows, add_row);
                    }
                });
    });
    out.toggle_multiline |= toggle_multiline;
    if multiline {
        let mut changed = false;
        for (row, n) in measured {
            changed |= rs.lines.set(row, n);
        }
        if changed {
            ui.ctx().request_repaint();
        }
    }

    if shown.len() == rs.columns.len() {
        rs.widths.shown = shown;
    }
    if let Some(cols) = fit {
        let cols = match cols {
            Some(c) => c..c + 1,
            None => 0..rs.columns.len(),
        };
        auto_fit(rs, cols, char_w);
        ui.ctx().request_repaint();
    }

    if let Some(c) = clicked_sort
        && rs.complete
    {
        rs.toggle_sort(c);
        *selection = None;
    }
    let n_cols = rs.columns.len();
    let hit = if select_all {
        Some((GridHit::Table, false))
    } else if let Some((r, shift)) = clicked_row {
        Some((GridHit::Row(r), shift))
    } else if let Some((c, shift)) = clicked_col {
        Some((GridHit::Column(c), shift))
    } else {
        clicked_cell.map(|(r, c, shift)| (GridHit::Cell(r, c), shift))
    };
    if let Some((hit, shift)) = hit {
        *selection = Some(Selection::click(
            selection.take(),
            hit,
            shift,
            total_rows,
            n_cols,
        ));
        // A double-click starts the cell editor, which takes focus next frame.
        if dbl_cell.is_none() {
            ui.memory_mut(|m| m.request_focus(grid_focus));
        }
    }
    let view = |rs: &ResultSet, edit: Option<&EditState>, r: usize, c: usize| {
        let col = &rs.columns[c];
        (
            format!("{} (row {})", col.name, r + 1),
            cell_text(rs, edit, r, c).0.unwrap_or_else(|| "NULL".into()),
        )
    };

    // Finish an inline edit.
    if let (Some((done, key)), Some(e)) = (finished_edit, edit.as_deref_mut())
        && let Some((pos, c, _)) = e.editing.take()
    {
        let cancelled = done.is_none();
        // An editor left without typing records nothing (#164): a NULL cell
        // opens empty and must not become ''.
        if let Some(text) = done
            && std::mem::take(&mut e.edit_dirty)
        {
            match row_ref(rs, pos) {
                RowRef::Existing(r) => e.set(r, c, Some(text), rs),
                RowRef::New(i) => e.inserted[i][c] = Some(Some(text)),
            }
        }
        // Enter, Tab and Esc hand the keyboard back to the grid; Enter and
        // Tab also move on to the next cell (#169).
        if cancelled || key.is_some() {
            let here = Some(Selection {
                anchor: (pos, c),
                focus: (pos, c),
            });
            *selection = match key {
                Some(m) => Some(Selection::moved(
                    here,
                    m,
                    false,
                    total_rows,
                    rs.columns.len(),
                    1,
                )),
                None => here,
            };
            ui.memory_mut(|m| m.request_focus(grid_focus));
            ui.ctx().request_repaint();
        }
    }

    if let Some((pos, c)) = dbl_cell {
        match edit.as_deref_mut() {
            Some(e)
                if e.editable(c)
                    && !matches!(row_ref(rs, pos), RowRef::Existing(r) if e.deleted.contains(&r)) =>
            {
                let current = cell_text(rs, Some(e), pos, c).0;
                let current = match (row_ref(rs, pos), current) {
                    (RowRef::New(i), _) if e.inserted[i][c].is_none() => String::new(),
                    (_, v) => v.unwrap_or_default(),
                };
                e.editing = Some((pos, c, current));
                e.focus_editor = true;
                e.edit_dirty = false;
            }
            _ => out.view = Some(view(rs, edit.as_deref(), pos, c)),
        }
    }
    // Typing into the selected cell starts editing it with that text.
    if let (Some(text), Some(e), Some(sel)) = (typed, edit.as_deref_mut(), *selection)
        && e.editing.is_none()
        && dbl_cell.is_none()
    {
        let (pos, c) = sel.focus;
        if pos < total_rows
            && e.editable(c)
            && !matches!(row_ref(rs, pos), RowRef::Existing(r) if e.deleted.contains(&r))
        {
            e.editing = Some((pos, c, text));
            e.focus_editor = true;
            e.edit_dirty = true;
        }
    }
    // Paste a block (from a spreadsheet or this grid) into the selected cells.
    if let (Some(text), Some(e), Some(sel)) = (paste, edit.as_deref_mut(), *selection)
        && let Some(pasted) = paste_block(e, rs, &sel, &text)
    {
        *selection = Some(pasted);
        ui.ctx().request_repaint();
    }
    if let Some((action, r, c)) = ctx_action {
        // Right-clicking outside the selection selects that cell first.
        let sel = match selection.as_ref() {
            Some(s) if s.contains(r, c) => *s,
            _ => Selection {
                anchor: (r, c),
                focus: (r, c),
            },
        };
        *selection = Some(sel);
        ui.memory_mut(|m| m.request_focus(grid_focus));
        match action {
            CellAction::Copy => copy_selection(ui, rs, edit.as_deref(), &sel, false, out),
            CellAction::CopyHeaders => copy_selection(ui, rs, edit.as_deref(), &sel, true, out),
            CellAction::CopyRow => {
                let row_sel = Selection::click(
                    None,
                    GridHit::Row(*sel.rows().start()),
                    false,
                    total_rows,
                    rs.columns.len(),
                );
                let row_sel = Selection::click(
                    Some(row_sel),
                    GridHit::Row(*sel.rows().end()),
                    true,
                    total_rows,
                    rs.columns.len(),
                );
                copy_selection(ui, rs, edit.as_deref(), &row_sel, false, out);
                *selection = Some(row_sel);
            }
            CellAction::CopyColumn => {
                let col_sel = Selection::click(
                    None,
                    GridHit::Column(*sel.cols().start()),
                    false,
                    total_rows,
                    rs.columns.len(),
                );
                let col_sel = Selection::click(
                    Some(col_sel),
                    GridHit::Column(*sel.cols().end()),
                    true,
                    total_rows,
                    rs.columns.len(),
                );
                copy_selection(ui, rs, edit.as_deref(), &col_sel, false, out);
                *selection = Some(col_sel);
            }
            CellAction::CopyTable => {
                let all =
                    Selection::click(None, GridHit::Table, false, total_rows, rs.columns.len());
                copy_selection(ui, rs, edit.as_deref(), &all, true, out);
                *selection = Some(all);
            }
            CellAction::View => out.view = Some(view(rs, edit.as_deref(), r, c)),
            _ => {
                if let Some(e) = edit {
                    apply_cell_action(e, rs, action, &sel);
                }
            }
        }
    }
    let picked = hit.is_some() || ctx_action.is_some();
    if ui.input(|i| i.pointer.any_click()) && !picked {
        // A click elsewhere hands keyboard copy back to the editor.
        ui.memory_mut(|m| {
            if m.has_focus(grid_focus) {
                m.surrender_focus(grid_focus);
            }
        });
    }
}

fn covers_rows(sel: &Selection, n_rows: usize) -> bool {
    n_rows == 0 || (*sel.rows().start() == 0 && *sel.rows().end() + 1 >= n_rows)
}

fn covers_cols(sel: &Selection, n_cols: usize) -> bool {
    n_cols > 0 && *sel.cols().start() == 0 && *sel.cols().end() + 1 >= n_cols
}

/// Copy the selected cells as the grid shows them: pending edits and new
/// rows included, a new row's unset (DEFAULT) cells empty.
fn copy_selection(
    ui: &egui::Ui,
    rs: &ResultSet,
    edit: Option<&EditState>,
    sel: &Selection,
    headers: bool,
    out: &mut GridOutput,
) {
    let n_rows = rs.len() + edit.map_or(0, |e| e.inserted.len());
    let (text, truncated) =
        selection_tsv_with(rs, sel, headers, COPY_ROW_LIMIT, n_rows, |pos, c| {
            match (row_ref(rs, pos), edit) {
                (RowRef::New(i), Some(e)) if e.inserted[i][c].is_none() => None,
                _ => cell_text(rs, edit, pos, c).0,
            }
        });
    ui.ctx().copy_text(text);
    if truncated {
        out.copy_note = Some(format!(
            "Copied the first {} rows. Export the result for the rest.",
            fmt_count(COPY_ROW_LIMIT)
        ));
    }
}

/// The first navigation key pressed this frame, taken out of the input: the
/// move, and whether Shift extends the selection. Tab and Shift+Tab only
/// when `tab`. The key event's own modifiers count, so Shift+arrow extends.
fn nav_key(i: &mut egui::InputState, tab: bool) -> Option<(Move, bool)> {
    use egui::Key;
    let mut found = None;
    i.events.retain(|e| {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers: m,
            ..
        } = e
        else {
            return true;
        };
        if found.is_some() || m.alt {
            return true;
        }
        let mv = match (key, m.command) {
            (Key::Home | Key::ArrowUp, true) => Move::Top,
            (Key::End | Key::ArrowDown, true) => Move::Bottom,
            (Key::ArrowLeft, true) => Move::RowStart,
            (Key::ArrowRight, true) => Move::RowEnd,
            (Key::ArrowUp, false) => Move::Up,
            (Key::ArrowDown, false) => Move::Down,
            (Key::ArrowLeft, false) => Move::Left,
            (Key::ArrowRight, false) => Move::Right,
            (Key::PageUp, false) => Move::PageUp,
            (Key::PageDown, false) => Move::PageDown,
            (Key::Home, false) => Move::RowStart,
            (Key::End, false) => Move::RowEnd,
            (Key::Tab, false) if tab => {
                found = Some((if m.shift { Move::Prev } else { Move::Next }, false));
                return false;
            }
            _ => return true,
        };
        found = Some((mv, m.shift));
        false
    });
    found
}

/// Paste tab-separated text while editing (#169). One value fills every
/// selected cell; a block lands at the selection's top-left cell, adding
/// new rows past the end. Read-only columns, deleted rows and fields past
/// the last column are skipped. An empty field is NULL, or DEFAULT in a new
/// row. Returns the cells pasted into.
fn paste_block(
    e: &mut EditState,
    rs: &ResultSet,
    sel: &Selection,
    text: &str,
) -> Option<Selection> {
    let block = parse_tsv(text);
    let width = block.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return None;
    }
    let n_cols = rs.columns.len();
    let (top, left) = (*sel.rows().start(), *sel.cols().start());
    let single = block.len() == 1 && width == 1;
    let (rows, cols) = if single {
        (sel.rows(), sel.cols())
    } else {
        (
            top..=top + block.len() - 1,
            left..=(left + width - 1).min(n_cols.saturating_sub(1)),
        )
    };
    if cols.is_empty() {
        return None;
    }
    for pos in rows.clone() {
        let line = &block[if single { 0 } else { pos - top }];
        if let RowRef::New(i) = row_ref(rs, pos) {
            while e.inserted.len() <= i {
                e.inserted.push(vec![None; n_cols]);
            }
        }
        for c in cols.clone() {
            let field = if single {
                line.first()
            } else {
                line.get(c - left)
            };
            let Some(field) = field else { continue };
            if !e.editable(c) {
                continue;
            }
            let value = (!field.is_empty()).then(|| field.clone());
            match row_ref(rs, pos) {
                RowRef::Existing(r) if e.deleted.contains(&r) => {}
                RowRef::Existing(r) => e.set(r, c, value, rs),
                RowRef::New(i) => e.inserted[i][c] = value.map(Some),
            }
        }
    }
    Some(Selection {
        anchor: (*rows.start(), *cols.start()),
        focus: (*rows.end(), *cols.end()),
    })
}

/// Edit actions apply to every selected row (and, for values, selected cell).
fn apply_cell_action(e: &mut EditState, rs: &ResultSet, action: CellAction, sel: &Selection) {
    for pos in sel.rows() {
        let rref = row_ref(rs, pos);
        match action {
            CellAction::DeleteRow => match rref {
                RowRef::Existing(r) => {
                    e.deleted.insert(r);
                }
                RowRef::New(_) => {}
            },
            CellAction::RestoreRow => {
                if let RowRef::Existing(r) = rref {
                    e.deleted.remove(&r);
                }
            }
            CellAction::SetNull | CellAction::SetDefault => {
                let cols: Vec<usize> = sel.cols().filter(|&c| e.editable(c)).collect();
                for c in cols {
                    match (rref, action) {
                        (RowRef::Existing(r), CellAction::SetNull) => e.set(r, c, None, rs),
                        (RowRef::New(i), CellAction::SetNull) => e.inserted[i][c] = Some(None),
                        (RowRef::New(i), CellAction::SetDefault) => e.inserted[i][c] = None,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // New rows are removed outright (after the loop, highest first).
    if action == CellAction::DeleteRow {
        let mut new_rows: Vec<usize> = sel
            .rows()
            .filter_map(|p| match row_ref(rs, p) {
                RowRef::New(i) => Some(i),
                RowRef::Existing(_) => None,
            })
            .collect();
        new_rows.sort_unstable_by(|a, b| b.cmp(a));
        for i in new_rows {
            if i < e.inserted.len() {
                e.inserted.remove(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_have_separators() {
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(1234), "1,234");
        assert_eq!(fmt_count(1_000_000), "1,000,000");
    }

    #[test]
    fn previews_are_short_single_lines() {
        assert_eq!(preview("a\nb"), "a…");
        assert_eq!(preview(&"x".repeat(300)).chars().count(), CELL_PREVIEW + 1);
        assert_eq!(preview("ok"), "ok");
    }

    #[test]
    fn truncated_results_are_flagged_on_their_tab() {
        use egui_kittest::kittest::Queryable;
        use sqail_client::proto::{Column, LogicalType, QueryEvent};
        let mut run = Run::new(1, "q".into());
        run.apply(QueryEvent::ResultStart {
            index: 0,
            columns: vec![Column {
                name: "n".into(),
                type_name: "int".into(),
                logical: LogicalType::Int,
            }],
        });
        run.apply(QueryEvent::Rows {
            index: 0,
            rows: vec![vec![1.into()], vec![2.into()]],
        });
        run.apply(QueryEvent::ResultEnd {
            index: 0,
            row_count: 2,
            truncated: true,
        });
        run.apply(QueryEvent::Done {
            elapsed_ms: 1,
            cancelled: false,
            in_transaction: None,
        });
        let h = egui_kittest::Harness::new_ui_state(
            |ui, run: &mut Run| {
                install_fonts(ui);
                results_ui(ui, run, Err("test".into()), false);
            },
            run,
        );
        h.get_by_label("Result 1 (2+)");
    }

    #[test]
    fn tooltips_are_capped() {
        assert_eq!(tooltip_text("a\nb"), "a\nb");
        let long = tooltip_text(&"x".repeat(5000));
        assert!(long.starts_with(&"x".repeat(TOOLTIP_CHARS)));
        assert!(long.contains("View value"), "{long}");
        let many = tooltip_text(&"l\n".repeat(100));
        assert_eq!(
            many.lines().filter(|l| l.starts_with('l')).count(),
            TOOLTIP_LINES
        );
    }

    /// A finished run with one result of text columns.
    fn text_run(names: &[&str], rows: Vec<Vec<serde_json::Value>>) -> Run {
        use sqail_client::proto::{Column, LogicalType, QueryEvent};
        let mut run = Run::new(1, "q".into());
        run.apply(QueryEvent::ResultStart {
            index: 0,
            columns: names
                .iter()
                .map(|n| Column {
                    name: (*n).into(),
                    type_name: "text".into(),
                    logical: LogicalType::Text,
                })
                .collect(),
        });
        let n = rows.len() as u64;
        run.apply(QueryEvent::Rows { index: 0, rows });
        run.apply(QueryEvent::ResultEnd {
            index: 0,
            row_count: n,
            truncated: false,
        });
        run.apply(QueryEvent::Done {
            elapsed_ms: 1,
            cancelled: false,
            in_transaction: None,
        });
        run
    }

    #[test]
    fn widths_are_measured_once_and_grow_with_later_rows() {
        let rows = |n: usize, long_at: usize| -> Vec<Vec<serde_json::Value>> {
            (0..n)
                .map(|i| {
                    vec![
                        if i == long_at {
                            "y".repeat(60)
                        } else {
                            "s".into()
                        }
                        .into(),
                    ]
                })
                .collect()
        };
        let mut run = text_run(&["c"], rows(10, usize::MAX));
        let rs = &mut run.results[0];
        update_widths(rs, 8.0);
        assert_eq!(rs.widths.sampled, 10);
        assert_eq!(rs.widths.chars, [header_chars(&rs.columns[0])]);
        assert!(!rs.widths.reset, "nothing shown yet, nothing to reset");

        // A long value far beyond the old 50-row sample still counts.
        let mut run = text_run(&["c"], rows(900, 800));
        let rs = &mut run.results[0];
        update_widths(rs, 8.0);
        assert_eq!(rs.widths.chars, [60]);
        // Measured once: nothing new to read.
        rs.widths.chars = vec![1];
        update_widths(rs, 8.0);
        assert_eq!(rs.widths.chars, [1]);
    }

    /// The app's fonts (they have the grid's icons), once per context.
    fn install_fonts(ui: &egui::Ui) {
        let done = egui::Id::unique("test-fonts");
        if !ui.data(|d| d.get_temp(done).unwrap_or(false)) {
            ui.data_mut(|d| d.insert_temp(done, true));
            crate::theme::install(ui.ctx());
        }
    }

    fn harness(run: Run, step_dt: f32) -> egui_kittest::Harness<'static, Run> {
        egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .with_step_dt(step_dt)
            .build_ui_state(
                |ui, run: &mut Run| {
                    install_fonts(ui);
                    ui.style_mut().interaction.tooltip_delay = 0.0;
                    results_ui(ui, run, Err("test".into()), false);
                },
                run,
            )
    }

    /// Long values: the starting width reaches past the first 50 rows, the
    /// cut-off text shows on hover, and auto-fit widens the column.
    #[test]
    fn long_values_widen_show_on_hover_and_auto_fit() {
        use egui_kittest::kittest::Queryable;

        let mut rows: Vec<Vec<serde_json::Value>> = (0..3000)
            .map(|i| vec![format!("k{i}").into(), "short".into()])
            .collect();
        rows[0][1] = "first line\nsecond line".into();
        rows[300][1] = "m".repeat(70).into();
        rows[2500][1] = "w".repeat(200).into();
        let mut h = harness(text_run(&["key", "body"], rows), 0.25);
        h.run();
        let char_w = 7.0; // monospace digits are wider than this
        let start = h.state().results[0].widths.shown.clone();
        assert_eq!(start.len(), 2);
        assert!(
            start[1] > 70.0 * char_w,
            "row 300 widens the column: {start:?}"
        );
        assert!(start[1] < 200.0 * char_w, "row 2500 is past the sample");

        // Hovering a cut-off cell shows the whole value.
        h.get_by_label("first line…").hover();
        h.run();
        h.get_by_label("first line\nsecond line");

        // Header menu → Auto-fit column.
        h.get_by_label("body").click_secondary();
        h.run();
        h.get_by_label("Auto-fit column").click();
        h.run();
        let fitted = h.state().results[0].widths.shown.clone();
        assert!(fitted[1] > 200.0 * char_w, "{fitted:?}");
        assert!(
            (fitted[0] - start[0]).abs() < 1.0,
            "other column kept: {start:?} → {fitted:?}"
        );
    }

    #[test]
    fn row_heights_grow_by_lines() {
        assert_eq!(row_height(0, 20.0, 14.0), 20.0);
        assert_eq!(row_height(1, 20.0, 14.0), 20.0);
        assert_eq!(row_height(3, 20.0, 14.0), 48.0);
    }

    /// Multi-line rows: off, a value with line breaks is one cut-off line;
    /// on (from the cell menu), its row grows to show every line.
    #[test]
    fn multi_line_rows_grow_with_the_toggle() {
        use egui_kittest::kittest::Queryable;

        struct S {
            run: Run,
            multiline: bool,
        }
        let mut rows: Vec<Vec<serde_json::Value>> =
            (0..5000).map(|i| vec![format!("v{i}").into()]).collect();
        rows[0][0] = "one\ntwo\nthree".into();
        rows[2][0] = (1..=30)
            .map(|i| format!("l{i}"))
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(
                |ui, s: &mut S| {
                    install_fonts(ui);
                    let out = results_ui(ui, &mut s.run, Err("test".into()), s.multiline);
                    if out.toggle_multiline {
                        s.multiline = !s.multiline;
                    }
                },
                S {
                    run: text_run(&["c"], rows),
                    multiline: false,
                },
            );
        h.run();
        let gap = |h: &egui_kittest::Harness<'_, S>, a: &str, b: &str| {
            h.get_by_label(b).rect().top() - h.get_by_label(a).rect().top()
        };
        let single = gap(&h, "1", "2");
        h.get_by_label("one…");

        h.get_by_label("one…").click_secondary();
        h.run();
        h.get_by_label("Multi-line rows").click();
        h.run();
        assert!(h.state().multiline);
        h.get_by_label("one\ntwo\nthree");
        let tall = gap(&h, "1", "2");
        assert!(tall > single * 1.8, "{single} → {tall}");
        // Capped at MAX_LINES, with an ellipsis.
        let capped = gap(&h, "3", "4");
        assert!(capped > tall * 2.0, "{capped}");
        assert!(
            capped < single * (MAX_LINES as f32 + 1.0),
            "at most {MAX_LINES} lines: {capped}"
        );
        let r = &h.state().run.results[0];
        assert_eq!(r.lines.get(2), MAX_LINES as u8);
        assert_eq!(r.lines.get(1), 1);

        // Off again: back to one line per row.
        h.get_by_label("one\ntwo\nthree").click_secondary();
        h.run();
        h.get_by_label("Multi-line rows").click();
        h.run();
        assert!(!h.state().multiline);
        h.get_by_label("one…");
        assert!((gap(&h, "1", "2") - single).abs() < 0.5);
    }

    /// Double-clicking the border right of a column fits that column.
    #[test]
    fn double_click_on_the_border_fits_the_column() {
        use egui_kittest::kittest::Queryable;

        let mut rows: Vec<Vec<serde_json::Value>> =
            (0..3000).map(|i| vec![format!("k{i}").into()]).collect();
        rows[2600][0] = "z".repeat(120).into();
        // Short frames, so two clicks in a row make a double-click.
        let mut h = harness(text_run(&["key"], rows), 0.05);
        h.run();
        let char_w = 7.0;
        assert!(h.state().results[0].widths.shown[0] < 120.0 * char_w);
        let arrow = h.get_all_by_label("▲▼").next().expect("sort arrow").rect();
        let border = egui::pos2(arrow.right() + 4.0, arrow.center().y);
        h.event(egui::Event::PointerMoved(border));
        h.step();
        for _ in 0..2 {
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton {
                    pos: border,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
        }
        h.run();
        let fitted = h.state().results[0].widths.shown.clone();
        assert!(fitted[0] > 120.0 * char_w, "{fitted:?}");
    }

    fn clipboard_text(h: &egui_kittest::Harness<'_, Run>) -> Vec<String> {
        h.output()
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    /// Row numbers, column names and the corner select; Ctrl+C copies TSV.
    #[test]
    fn rows_columns_and_the_table_copy_to_the_clipboard() {
        use egui::Modifiers;
        use egui_kittest::kittest::Queryable;
        use sqail_client::proto::{Column, LogicalType, QueryEvent};

        let mut run = Run::new(1, "q".into());
        run.apply(QueryEvent::ResultStart {
            index: 0,
            columns: vec![
                Column {
                    name: "alpha".into(),
                    type_name: "text".into(),
                    logical: LogicalType::Text,
                },
                Column {
                    name: "beta".into(),
                    type_name: "text".into(),
                    logical: LogicalType::Text,
                },
            ],
        });
        // Cell text must not be "1" or "2": those are the row-number labels.
        run.apply(QueryEvent::Rows {
            index: 0,
            rows: vec![vec!["x".into(), "y".into()], vec!["p".into(), "q".into()]],
        });
        run.apply(QueryEvent::ResultEnd {
            index: 0,
            row_count: 2,
            truncated: false,
        });
        run.apply(QueryEvent::Done {
            elapsed_ms: 1,
            cancelled: false,
            in_transaction: None,
        });

        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(
                |ui, run: &mut Run| {
                    install_fonts(ui);
                    results_ui(ui, run, Err("test".into()), false);
                },
                run,
            );

        h.get_by_label("1").click();
        h.step();
        let sel = h.state().selection.expect("row selected");
        assert_eq!(sel.rows(), 0..=0);
        assert_eq!(sel.cols(), 0..=1);
        assert!(h.state().results[0].sort.is_none());

        h.get_by_label("2").click_modifiers(Modifiers::SHIFT);
        h.step();
        let sel = h.state().selection.expect("rows selected");
        assert_eq!(sel.rows(), 0..=1);
        assert_eq!(sel.cols(), 0..=1);

        h.get_by_label("alpha").click();
        h.step();
        let sel = h.state().selection.expect("column selected");
        assert_eq!(sel.rows(), 0..=1);
        assert_eq!(sel.cols(), 0..=0);
        assert!(h.state().results[0].sort.is_none());

        h.get_by_label("#").click();
        h.step();
        let sel = h.state().selection.expect("table selected");
        assert_eq!(sel.rows(), 0..=1);
        assert_eq!(sel.cols(), 0..=1);

        // egui_kittest does not turn Ctrl+C into Event::Copy; the app does.
        h.event(egui::Event::Copy);
        h.step();
        assert_eq!(clipboard_text(&h), vec!["x\ty\np\tq\n".to_string()]);
        // Focus has to survive the copy, or a second Ctrl+C copies nothing.
        h.event(egui::Event::Copy);
        h.step();
        assert_eq!(clipboard_text(&h), vec!["x\ty\np\tq\n".to_string()]);

        h.event(egui::Event::ModifiersChanged(Modifiers::SHIFT));
        h.step();
        h.event(egui::Event::Copy);
        h.step();
        assert_eq!(
            clipboard_text(&h),
            vec!["alpha\tbeta\nx\ty\np\tq\n".to_string()]
        );
        h.event(egui::Event::ModifiersChanged(Modifiers::default()));
        h.step();

        // The arrow sorts and leaves the selection clear. The name does not.
        h.get_all_by_label("▲▼").next().expect("sort").click();
        h.step();
        assert_eq!(h.state().results[0].sort, Some((0, true)));
        assert!(h.state().selection.is_none());

        // A row click gives the grid keyboard focus, so Ctrl+A selects the table.
        h.get_by_label("1").click();
        h.step();
        h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
        h.step();
        let sel = h.state().selection.expect("ctrl+a");
        assert_eq!(sel.rows(), 0..=1);
        assert_eq!(sel.cols(), 0..=1);
    }

    /// A run of `SELECT id, name FROM t` (rows 10/NULL and 20/'b') being
    /// edited.
    fn edit_run() -> Run {
        use sqail_client::proto::{Column, ColumnInfo, Engine, LogicalType, QueryEvent};
        let sql = "SELECT id, name FROM t";
        let mut run = Run::new(1, sql.into());
        let columns = vec![
            Column {
                name: "id".into(),
                type_name: "int4".into(),
                logical: LogicalType::Int,
            },
            Column {
                name: "name".into(),
                type_name: "text".into(),
                logical: LogicalType::Text,
            },
        ];
        run.apply(QueryEvent::ResultStart {
            index: 0,
            columns: columns.clone(),
        });
        run.apply(QueryEvent::Rows {
            index: 0,
            rows: vec![
                vec![10.into(), serde_json::Value::Null],
                vec![20.into(), "b".into()],
            ],
        });
        run.apply(QueryEvent::ResultEnd {
            index: 0,
            row_count: 2,
            truncated: false,
        });
        run.apply(QueryEvent::Done {
            elapsed_ms: 1,
            cancelled: false,
            in_transaction: None,
        });
        let info = |name: &str, ordinal: i64, ty: &str, pk: bool| -> ColumnInfo {
            serde_json::from_value(serde_json::json!({
                "name": name, "ordinal": ordinal, "data_type": ty,
                "nullable": !pk, "primary_key": pk,
            }))
            .unwrap()
        };
        let table = [
            info("id", 1, "integer", true),
            info("name", 2, "text", false),
        ];
        let source = crate::editing::source_table(sql, Engine::Postgres).unwrap();
        let e = EditState::new(Engine::Postgres, source, &columns, &table).unwrap();
        run.edit = Some((0, e));
        run
    }

    fn edits<'a>(h: &'a egui_kittest::Harness<'_, Run>) -> &'a EditState {
        &h.state().edit.as_ref().expect("editing").1
    }

    /// Opening the editor on a NULL cell and clicking away records nothing;
    /// typing does (#164).
    #[test]
    fn leaving_an_unchanged_editor_keeps_null() {
        use egui_kittest::kittest::Queryable;

        let mut h = harness(edit_run(), 0.25);
        h.run();
        h.get_by_label("NULL").click();
        h.run();
        h.key_press(egui::Key::F2);
        h.run();
        assert!(edits(&h).editing.is_some(), "F2 opens the editor");
        // Focus moves to another cell: the editor closes.
        h.get_by_label("b").click();
        h.run();
        assert!(edits(&h).editing.is_none());
        assert_eq!(edits(&h).pending(), 0, "NULL must not become ''");
        h.get_by_label("NULL");

        // Typing then leaving commits.
        h.get_by_label("NULL").click();
        h.run();
        h.key_press(egui::Key::F2);
        h.run();
        h.event(egui::Event::Text("new".into()));
        h.run();
        h.get_by_label("b").click();
        h.run();
        assert_eq!(
            edits(&h).changes.get(&0).and_then(|m| m.get(&1)),
            Some(&Some("new".to_string()))
        );
    }

    /// Copy while editing copies the pending values and the new rows (#164).
    #[test]
    fn copy_in_edit_mode_shows_pending_values() {
        use egui_kittest::kittest::Queryable;

        let mut run = edit_run();
        let (_, e) = run.edit.as_mut().unwrap();
        e.set(1, 1, Some("changed".into()), &run.results[0]);
        e.inserted.push(vec![None, Some(Some("added".into()))]);
        let mut h = harness(run, 0.25);
        h.run();
        h.get_by_label("#").click();
        h.run();
        h.event(egui::Event::Copy);
        h.step();
        assert_eq!(
            clipboard_text(&h),
            vec!["10\t\n20\tchanged\n\tadded\n".to_string()]
        );
        // One cell copies its value alone, without a line break (#166).
        h.get_by_label("changed").click();
        h.run();
        h.event(egui::Event::Copy);
        h.step();
        assert_eq!(clipboard_text(&h), vec!["changed".to_string()]);
    }

    fn focus_of(h: &egui_kittest::Harness<'_, Run>) -> (usize, usize) {
        h.state().selection.expect("a selection").focus
    }

    /// Arrows, Page and Home/End keys move the selected cell while the grid
    /// has focus, and the view follows it (#169).
    #[test]
    fn keys_move_the_selected_cell_and_scroll_to_it() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;

        let rows = (0..300)
            .map(|i| vec![format!("a{i}").into(), format!("b{i}").into()])
            .collect();
        let mut h = harness(text_run(&["x", "y"], rows), 0.25);
        h.run();
        h.key_press(Key::ArrowDown);
        h.run();
        assert!(h.state().selection.is_none(), "the grid has no focus yet");

        h.get_by_label("a0").click();
        h.run();
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(focus_of(&h), (1, 0));
        h.key_press(Key::ArrowRight);
        h.run();
        assert_eq!(focus_of(&h), (1, 1));
        h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowUp);
        h.run();
        let sel = h.state().selection.unwrap();
        assert_eq!((sel.anchor, sel.focus), ((1, 1), (0, 1)), "Shift extends");
        h.key_press(Key::PageDown);
        h.run();
        let (r, _) = focus_of(&h);
        assert!(r > 5 && r < 40, "a page down: {r}");
        assert_eq!(h.state().selection.unwrap().anchor, (r, 1));

        h.key_press_modifiers(Modifiers::COMMAND, Key::End);
        h.run();
        assert_eq!(focus_of(&h), (299, 1));
        let last = h.get_by_label("b299").rect();
        assert!(last.bottom() <= 500.0, "scrolled into view: {last:?}");
        h.key_press(Key::Home);
        h.run();
        assert_eq!(focus_of(&h), (299, 0));
        h.key_press(Key::End);
        h.run();
        assert_eq!(focus_of(&h), (299, 1));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
        h.run();
        assert_eq!(focus_of(&h), (0, 1));
        assert!(h.get_by_label("b0").rect().top() >= 0.0);
    }

    /// While editing: typing starts the editor, Enter commits and moves
    /// down, Tab and Shift+Tab move along the row, Esc cancels (#169).
    #[test]
    fn edit_keys_type_commit_and_move() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;

        let mut h = harness(edit_run(), 0.25);
        h.run();
        h.get_by_label("NULL").click();
        h.run();
        h.event(egui::Event::Text("x".into()));
        h.run();
        assert_eq!(edits(&h).editing, Some((0, 1, "x".to_string())));
        h.event(egui::Event::Text("y".into()));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert!(edits(&h).editing.is_none());
        assert_eq!(edits(&h).changes[&0][&1], Some("xy".to_string()));
        assert_eq!(focus_of(&h), (1, 1), "Enter moves down");

        // The grid kept the keyboard: Shift+Tab, type, Tab.
        h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
        h.run();
        assert_eq!(focus_of(&h), (1, 0));
        h.event(egui::Event::Text("7".into()));
        h.run();
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(edits(&h).changes[&1][&0], Some("7".to_string()));
        assert_eq!(focus_of(&h), (1, 1), "Tab moves right");

        // Enter on a cell opens its editor; Esc cancels and keeps the cell.
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(edits(&h).editing, Some((1, 1, "b".to_string())));
        h.event(egui::Event::Text("zz".into()));
        h.run();
        h.key_press(Key::Escape);
        h.run();
        assert!(edits(&h).editing.is_none());
        assert!(!edits(&h).changes[&1].contains_key(&1), "cancelled");
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(focus_of(&h), (0, 1), "the grid has the keyboard again");
    }

    /// Pasting TSV while editing fills the cells from the selected one and
    /// adds rows; one value fills the whole selection (#169).
    #[test]
    fn paste_fills_cells_and_adds_rows() {
        use egui_kittest::kittest::Queryable;

        let mut h = harness(edit_run(), 0.25);
        h.run();
        h.get_by_label("20").click();
        h.run();
        h.event(egui::Event::Paste(
            "21\tq\r\n\"\"\t\"two\nlines\"\r\n30\t\r\n".into(),
        ));
        h.run();
        let e = edits(&h);
        assert_eq!(e.changes[&1][&0], Some("21".to_string()));
        assert_eq!(e.changes[&1][&1], Some("q".to_string()));
        assert_eq!(
            e.inserted,
            vec![
                vec![None, Some(Some("two\nlines".to_string()))],
                vec![Some(Some("30".to_string())), None],
            ],
            "empty fields leave a new row's DEFAULT"
        );
        let sel = h.state().selection.unwrap();
        assert_eq!((sel.anchor, sel.focus), ((1, 0), (3, 1)));

        // One value into a selected column fills every cell of it.
        h.get_by_label("name").click();
        h.run();
        h.event(egui::Event::Paste("z".into()));
        h.run();
        let e = edits(&h);
        assert_eq!(e.changes[&0][&1], Some("z".to_string()));
        assert_eq!(e.changes[&1][&1], Some("z".to_string()));
        assert_eq!(e.inserted[0][1], Some(Some("z".to_string())));
        assert_eq!(e.inserted[1][1], Some(Some("z".to_string())));
        assert_eq!(e.inserted.len(), 2, "no rows added");
    }
}
