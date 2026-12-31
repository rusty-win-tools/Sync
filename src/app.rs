use crate::{
    engine::{Action, Entry, Review, Summary},
    guard,
    jobs::{Catalog, Job, Mode},
    runner::{Outcome, Request, Runner, Status},
};
use pulse_ui::{self as suite, Palette, Shell, eframe, egui::*};
use std::{path::PathBuf, sync::atomic::Ordering, time::Duration};

const JOBS: usize = 0;
const SETUP: usize = 1;
const REVIEW: usize = 2;
const ACTIVITY: usize = 3;
const PAGES: &[(&str, &str)] = &[
    ("\u{e895}", "Jobs"),
    ("\u{e713}", "Set up"),
    ("\u{e8a5}", "Review"),
    ("\u{e81c}", "Activity"),
];

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Copies,
    Conflicts,
    Kept,
}

struct Diff {
    review: Box<Review>,
    filter: Filter,
    query: String,
    visible: Vec<usize>,
    selected: Option<usize>,
    summary: Summary,
}

fn action_text(action: Action) -> &'static str {
    match action {
        Action::Add(0) => "Add →",
        Action::Add(_) => "← Add",
        Action::Update(0) => "Update →",
        Action::Update(_) => "← Update",
        Action::Conflict(_) => "Conflict",
        Action::Keep => "Keep right",
    }
}

fn size(item: &Option<Entry>) -> String {
    match item {
        Some(item) if item.dir() => "Folder".into(),
        Some(item) => suite::bytes(item.size),
        None => "—".into(),
    }
}

fn evidence(item: &Option<Entry>) -> String {
    let Some(entry) = item else {
        return "Missing".into();
    };
    let date = chrono::DateTime::<chrono::Local>::from(entry.modified);
    let hash = entry.hash.as_deref().map(|h| &h[..12]).unwrap_or("folder");
    format!(
        "{}   ·   {}   ·   {hash}",
        size(item),
        date.format("%Y-%m-%d %H:%M:%S")
    )
}

impl Diff {
    fn new(review: Box<Review>) -> Self {
        let summary = review.summary();
        let mut diff = Self {
            review,
            summary,
            selected: None,
            filter: Filter::All,
            query: String::new(),
            visible: vec![],
        };
        diff.filter();
        diff
    }

    fn filter(&mut self) {
        let mut query = suite::TextFilter::new(&self.query);
        self.visible.clear();
        for (i, row) in self.review.plan.rows.iter().enumerate() {
            let include = match self.filter {
                Filter::All => true,
                Filter::Copies => matches!(row.action, Action::Add(_) | Action::Update(_)),
                Filter::Conflicts => matches!(row.action, Action::Conflict(_)),
                Filter::Kept => row.action == Action::Keep,
            };
            if include && query.matches(&row.path) {
                self.visible.push(i);
            }
        }
        if self.selected.is_none_or(|i| !self.visible.contains(&i)) {
            self.selected = self.visible.first().copied();
        }
    }

    fn draw(&mut self, ui: &mut Ui, t: Palette, rows_height: f32) {
        let plan = &self.review.plan;
        suite::panel(ui, t, |ui| {
            ui.horizontal(|ui| {
                suite::badge(
                    ui,
                    t,
                    if plan.first {
                        "First comparison"
                    } else {
                        "Dry run"
                    },
                );
                ui.add(Label::new(suite::section(&plan.job.name)).truncate());
            });
            ui.label(self.summary.describe());
            ui.label(suite::small(
                t,
                format!(
                    "{} identical · {} excluded or blocked · {} · select a row to inspect",
                    plan.equal,
                    plan.skipped,
                    plan.job.mode.label()
                ),
            ));
        });
        let before = (self.filter, self.query.clone());
        ui.horizontal_wrapped(|ui| {
            for (filter, label) in [
                (Filter::All, "All"),
                (Filter::Copies, "Copies"),
                (Filter::Conflicts, "Conflicts"),
                (Filter::Kept, "Kept"),
            ] {
                ui.selectable_value(&mut self.filter, filter, label);
            }
            suite::search(
                ui,
                &mut self.query,
                "Filter paths   Ctrl+F",
                (ui.available_width() - 22.).max(140.),
            );
        });
        if before.0 != self.filter || before.1 != self.query {
            self.filter();
        }
        if self.visible.is_empty() {
            let message = if self.review.plan.rows.is_empty() {
                "No file changes. Apply to record the baseline or start watching."
            } else {
                "No matches. Filters do not change what will be applied."
            };
            suite::empty(ui, t, "\u{e73e}", "No rows here", message);
            return;
        }
        let columns =
            |ui: &mut Ui, path: &str, left: &str, right: &str, action: &str, header, selected| {
                suite::row(
                    ui,
                    t,
                    &[
                        (path, 0.48, Align::Min),
                        (left, 0.16, Align::Max),
                        (right, 0.16, Align::Max),
                        (action, 0.20, Align::Center),
                    ],
                    header,
                    selected,
                )
            };
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.;
            columns(ui, "Relative path", "Left", "Right", "Plan", true, false);
            ScrollArea::vertical()
                .id_salt("changes")
                .max_height(rows_height)
                .auto_shrink([false, true])
                .show_rows(ui, suite::ROW, self.visible.len(), |ui, range| {
                    for index in range {
                        let i = self.visible[index];
                        let row = &self.review.plan.rows[i];
                        let action = if self.review.omitted.contains(&i) {
                            "Skip once"
                        } else {
                            match self.review.choices.get(&i) {
                                Some(0) => "Use left →",
                                Some(_) => "← Use right",
                                None => action_text(row.action),
                            }
                        };
                        let r = columns(
                            ui,
                            &row.path,
                            &size(&row.sides[0]),
                            &size(&row.sides[1]),
                            action,
                            false,
                            self.selected == Some(i),
                        );
                        if matches!(row.action, Action::Conflict(_))
                            && !self.review.choices.contains_key(&i)
                        {
                            ui.painter().rect_filled(
                                Rect::from_min_size(r.rect.min + vec2(0., 7.), vec2(3., 30.)),
                                2,
                                t.warning,
                            );
                        }
                        if r.on_hover_text(&row.path).clicked() {
                            self.selected = Some(i);
                        }
                    }
                });
        });
        if let Some(index) = self.selected {
            let row = &self.review.plan.rows[index];
            let mut choice = self.review.choices.get(&index).copied();
            let mut omit = self.review.omitted.contains(&index);
            suite::panel(ui, t, |ui| {
                ui.add(Label::new(suite::section(&row.path)).truncate())
                    .on_hover_text(&row.path);
                for (side, label) in ["Left", "Right"].into_iter().enumerate() {
                    let full = self.review.plan.job.root(side).join(&row.path);
                    ui.horizontal(|ui| {
                        if ui
                            .small_button(format!("Copy {label} path"))
                            .on_hover_text(full.display().to_string())
                            .clicked()
                        {
                            ui.ctx().copy_text(full.display().to_string());
                        }
                        ui.add(Label::new(suite::small(t, evidence(&row.sides[side]))).truncate())
                            .on_hover_text(
                                row.sides[side]
                                    .as_ref()
                                    .and_then(|s| s.hash.as_deref())
                                    .unwrap_or("No file hash"),
                            );
                    });
                }
                if let Action::Conflict(reason) = row.action {
                    ui.colored_label(t.warning, reason);
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut choice, None, "Skip");
                        for (side, label) in ["Use left", "Use right"].into_iter().enumerate() {
                            if row.can_use(side, self.review.plan.job.mode) {
                                ui.selectable_value(&mut choice, Some(side), label);
                            }
                        }
                    });
                } else if row.optional() {
                    ui.checkbox(&mut omit, "Skip this file for this run only");
                } else if row.action == Action::Keep {
                    ui.label(suite::small(
                        t,
                        "Right-only items stay in place. No deletions propagate.",
                    ));
                }
            });
            if omit != self.review.omitted.contains(&index) {
                if omit {
                    self.review.omitted.insert(index);
                } else {
                    self.review.omitted.remove(&index);
                }
                self.summary = self.review.summary();
            }
            if choice != self.review.choices.get(&index).copied() {
                if let Some(side) = choice {
                    self.review.choices.insert(index, side);
                } else {
                    self.review.choices.remove(&index);
                }
                self.summary = self.review.summary();
            }
        }
    }
}

enum Confirm {
    Apply(bool),
    Forget(Job),
    ReplaceDraft(Job),
}

pub struct SyncApp {
    shell: Shell,
    page: usize,
    catalog: Catalog,
    load_error: Option<String>,
    runner: Option<Runner>,
    selected: Option<u64>,
    draft: Job,
    dirty: bool,
    diff: Option<Diff>,
    confirm: Option<Confirm>,
    error: Option<String>,
    log_query: String,
    failures: bool,
}

impl SyncApp {
    pub fn new(ctx: &Context, shell: Shell) -> Self {
        let catalog = Catalog::load(&shell.dir);
        let runner = Runner::start(&shell.dir, ctx);
        let load_error = catalog
            .as_ref()
            .err()
            .or_else(|| runner.as_ref().err())
            .map(|err| {
                format!(
                    "Sync is unavailable. Check {} and restart: {err:#}",
                    shell.dir.display()
                )
            });
        let catalog = catalog.unwrap_or_default();
        let selected = catalog.jobs.first().map(|j| j.id);
        Self {
            shell,
            page: JOBS,
            catalog,
            selected,
            runner: runner.ok(),
            load_error,
            draft: Job::default(),
            dirty: false,
            diff: None,
            confirm: None,
            error: None,
            log_query: String::new(),
            failures: false,
        }
    }

    fn submit(&mut self, request: Request) {
        if let Some(runner) = &mut self.runner
            && let Err(e) = runner.submit(request)
        {
            self.error = Some(format!("{e:#}"));
        }
    }

    fn replace_draft(&mut self, job: Job) {
        if self.dirty {
            self.confirm = Some(Confirm::ReplaceDraft(job));
        } else {
            self.draft = job;
            self.page = SETUP;
        }
    }

    fn accept_results(&mut self) {
        let Some(result) = self.runner.as_mut().and_then(Runner::take) else {
            return;
        };
        match result {
            Ok(Outcome::Draft(job)) => {
                self.replace_draft(job);
                self.shell
                    .notice("Draft only. Review the paths, then save when ready.");
            }
            Ok(Outcome::Reviewed(review)) => {
                self.selected = Some(review.plan.job.id);
                self.diff = Some(Diff::new(review));
                self.page = REVIEW;
            }
            Ok(Outcome::Applied(id, summary, watching)) => {
                self.selected = Some(id);
                self.page = JOBS;
                self.shell.notice(format!(
                    "{} · {}",
                    if watching {
                        "Continuous sync started"
                    } else {
                        "Applied"
                    },
                    summary.describe()
                ));
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn scan(&mut self, job: Job) {
        self.diff = None;
        self.selected = Some(job.id);
        self.submit(Request::Review(job));
    }

    fn save(&mut self, compare: bool) {
        match self.catalog.upsert(&self.shell.dir, self.draft.clone()) {
            Ok(id) => {
                let job = self.catalog.get(id).unwrap().clone();
                self.selected = Some(id);
                self.draft = job.clone();
                self.dirty = false;
                self.diff = None;
                if compare {
                    self.scan(job);
                } else {
                    self.page = JOBS;
                    self.shell
                        .notice("Job saved. Run a review to start syncing.");
                }
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn jobs(&mut self, ui: &mut Ui, status: &Status, busy: bool) {
        let t = self.shell.t;
        suite::header(ui, "Folder jobs", |ui| {
            if suite::primary(ui, t, "+ New job").clicked() {
                self.replace_draft(Job::default());
            }
            if !status.timers.is_empty()
                && ui.button("Pause all").clicked()
                && let Some(runner) = &self.runner
            {
                runner.pause(None);
            }
        });
        ScrollArea::vertical().id_salt("job-list").show(ui, |ui| {
            if self.catalog.jobs.is_empty() {
                suite::empty(ui, t, "\u{e895}", "Choose two folders", "Drop one or two folders here, or select New job. Compare before copying; no deletions are mirrored.");
                suite::panel(ui, t, |ui| {
                    ui.label(suite::section("Local, external or network"));
                    ui.label("Use drive letters or an existing SMB share. Connect in Windows first. Sync uses your current Windows permissions.");
                    ui.label(suite::small(t, "Review changes → choose conflict winners → apply once or keep watching."));
                });
                return;
            }
            ui.horizontal_wrapped(|ui| {
                suite::badge(ui, t, &format!("{} watching", status.timers.len()));
                ui.label(suite::small(t, "Continuous jobs run only while Sync is open. Restarting leaves them paused."));
            });
            if let Some(job) = self.selected.and_then(|id| self.catalog.get(id)).cloned() {
                let active = status.timers.contains_key(&job.id);
                suite::panel(ui, t, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(suite::section(&job.name));
                        suite::badge(ui, t, job.mode.label());
                        ui.label(suite::small(t, format!("Every {}s", job.interval)));
                    });
                    for (side, label) in ["Left", "Right"].into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.small_button("Copy versions path").clicked() {
                                ui.ctx().copy_text(job.root(side).join(guard::VERSIONS).display().to_string());
                                self.shell.notice("Path copied. The folder appears after the first replacement.");
                            }
                            let text = format!("{label}   {}", job.folders[side]);
                            ui.add(Label::new(&text).truncate()).on_hover_text(text);
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        if active && ui.button("Pause").clicked()
                            && let Some(runner) = &self.runner {
                            runner.pause(Some(job.id));
                        }
                        ui.add_enabled_ui(!busy, |ui| {
                            if suite::primary(ui, t, if active { "Pause & review" } else { "Review changes" }).clicked() {
                                self.scan(job.clone());
                            }
                            if ui.add_enabled(!active, Button::new("Edit")).clicked() {
                                self.replace_draft(job.clone());
                            }
                            if ui.add_enabled(!active, Button::new("Remove")).clicked() {
                                self.confirm = Some(Confirm::Forget(job.clone()));
                            }
                        });
                    });
                    if let Some(log) = status.logs.iter().find(|l| l.task.ends_with(&format!("· {}", job.name))) {
                        let color = if log.failed { t.danger } else { t.sub };
                        let line = format!("{}   {}", log.time, log.detail);
                        ui.add(Label::new(RichText::new(&line).color(color).small()).truncate()).on_hover_text(line);
                    }
                });
            }
            ui.label(suite::section(format!("Saved jobs · {}", self.catalog.jobs.len())));
            for job in &self.catalog.jobs {
                let state = status.timers.get(&job.id).map_or_else(|| "Paused".into(), |due|
                    format!("Next scan in {}s", due.saturating_duration_since(std::time::Instant::now()).as_secs()));
                let title = format!("{}   ·   {state}", job.name);
                let detail = format!("{}   {}   {}", job.folders[0], if job.mode == Mode::Both { "↔" } else { "→" }, job.folders[1]);
                if suite::item(ui, t, &title, &detail, self.selected == Some(job.id)).on_hover_text(&detail).clicked() {
                    self.selected = Some(job.id);
                }
            }
        });
    }

    fn setup(&mut self, ui: &mut Ui, status: &Status, busy: bool) {
        let t = self.shell.t;
        let active = status.timers.contains_key(&self.draft.id);
        suite::header(
            ui,
            if self.draft.id == 0 {
                "New job"
            } else {
                "Edit job"
            },
            |ui| {
                ui.add_enabled_ui(!active && !busy, |ui| {
                    if suite::primary(ui, t, "Save & review").clicked() {
                        self.save(true);
                    }
                    if ui.button("Save only").clicked() {
                        self.save(false);
                    }
                });
            },
        );
        if active {
            ui.colored_label(t.warning, "Pause this job before editing its settings.");
        }
        ScrollArea::vertical().id_salt("setup").show(ui, |ui| {
            ui.add_enabled_ui(!active, |ui| {
                let before = self.draft.clone();
                suite::panel(ui, t, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(suite::section("Job name"));
                        ui.add(TextEdit::singleline(&mut self.draft.name).hint_text("e.g. Studio archive").desired_width(f32::INFINITY));
                    });
                    for (folder, name) in self.draft.folders.iter_mut().zip(["Left", "Right"]) {
                        ui.horizontal(|ui| {
                            if ui.button(format!("Browse {name}")).clicked()
                                && let Some(path) = rfd::FileDialog::new().set_title(format!("{name} folder")).pick_folder() {
                                *folder = path.display().to_string();
                            }
                            ui.add(TextEdit::singleline(folder).desired_width(f32::INFINITY).hint_text(r"D:\Folder  or  \\server\share\folder"));
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Swap sides").clicked() {
                            self.draft.folders.swap(0, 1);
                        }
                        for mode in [Mode::Forward, Mode::Both] {
                            ui.selectable_value(&mut self.draft.mode, mode, mode.label());
                        }
                    });
                    ui.label(suite::small(t, if self.draft.mode == Mode::Both {
                        "New files and single-sided edits travel both ways. Disagreements and missing synced files require review."
                    } else {
                        "Copy from left only. Extra right-side files stay in place. Edits on the right require review."
                    }));
                });
                suite::panel(ui, t, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(suite::section("Watch interval"));
                        ui.add(DragValue::new(&mut self.draft.interval).range(10..=86400).suffix(" s"));
                        ui.label(suite::small(t, "Starts only after review and confirmation"));
                    });
                    ui.label(suite::section("Exclude on both sides"));
                    ui.add(TextEdit::multiline(&mut self.draft.excludes).desired_rows(4).code_editor()
                        .desired_width(f32::INFINITY).hint_text("*.tmp\ncache\nwork\\private\\**"));
                    ui.label(suite::small(t, "One case-insensitive glob per line. A folder name skips its subtree. Staging and version folders are always excluded."));
                    if self.catalog.get(self.draft.id).is_some_and(|job| !job.same_scope(&self.draft)) {
                        ui.colored_label(t.warning, "Changing folders, direction or excludes starts a fresh comparison baseline.");
                    }
                });
                self.dirty |= self.draft != before;
            });
        });
    }

    fn review(&mut self, ui: &mut Ui, busy: bool) {
        let t = self.shell.t;
        let Some(diff) = &mut self.diff else {
            ui.heading("Review");
            suite::empty(
                ui,
                t,
                "\u{e8a5}",
                "No comparison open",
                "Select a saved job and choose Review changes. Neither folder is modified by a comparison.",
            );
            if ui.button("Go to jobs").clicked() {
                self.page = JOBS;
            }
            return;
        };
        let mut rescan = false;
        suite::header(ui, "Review", |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                ui.add_enabled_ui(
                    diff.summary.conflicts == 0 && diff.review.omitted.is_empty(),
                    |ui| {
                        if suite::primary(ui, t, "Apply + watch").clicked() {
                            self.confirm = Some(Confirm::Apply(true));
                        }
                    },
                )
                .response
                .on_disabled_hover_text("Resolve conflicts and include all planned copies first");
                if ui.button("Apply once").clicked() {
                    self.confirm = Some(Confirm::Apply(false));
                }
                rescan = ui.button("Rescan").clicked();
            });
        });
        let height = (ui.available_height() - 450.).max(134.);
        ScrollArea::vertical()
            .id_salt("review")
            .show(ui, |ui| diff.draw(ui, t, height));
        if rescan {
            let job = diff.review.plan.job.clone();
            self.scan(job);
        }
    }

    fn activity(&mut self, ui: &mut Ui, status: &Status) {
        let t = self.shell.t;
        suite::header(ui, "Activity", |ui| {
            ui.checkbox(&mut self.failures, "Errors only");
        });
        suite::filter_bar(
            ui,
            t,
            &mut self.log_query,
            "Find jobs, times or errors",
            &format!("{} events", status.logs.len()),
        );
        if let Some(error) = &status.log_error {
            ui.colored_label(t.danger, error);
        }
        let mut filter = suite::TextFilter::new(&self.log_query);
        ScrollArea::vertical().id_salt("log").show(ui, |ui| {
            let mut found = false;
            for log in status.logs.iter() {
                if (self.failures && !log.failed) || !(filter.matches(&log.task) || filter.matches(&log.detail) || filter.matches(&log.time)) {
                    continue;
                }
                found = true;
                suite::panel(ui, t, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(suite::small(t, &log.time));
                        ui.colored_label(if log.failed { t.danger } else { t.accent }, &log.task);
                    });
                    ui.add(Label::new(&log.detail).wrap().selectable(true));
                });
            }
            if !found {
                suite::empty(ui, t, "\u{e81c}", "No matching activity", "Reviews, sync runs and pauses appear here. The last 300 events are saved locally.");
            }
        });
    }

    fn dialogs(&mut self, ctx: &Context) {
        let t = self.shell.t;
        if let Some(error) = &self.error {
            if suite::dialog(ctx, t, "Could not finish", |ui| {
                ScrollArea::vertical().max_height(230.).show(ui, |ui| {
                    ui.add(Label::new(error).wrap().selectable(true));
                });
                ui.label(suite::small(
                    t,
                    "Check Activity and review again. Completed copies and backups are retained.",
                ));
                ui.button("Close").clicked()
            }) {
                self.error = None;
            }
            return;
        }
        let Some(confirm) = &self.confirm else { return };
        let mut accept = false;
        let close = suite::dialog(ctx, t, "Confirm", |ui| {
            let label = match confirm {
                Confirm::Apply(watch) => {
                    let Some(diff) = &self.diff else { return true };
                    let job = &diff.review.plan.job;
                    ScrollArea::vertical().max_height(118.).show(ui, |ui| {
                        ui.label(suite::section(&job.name));
                        ui.add(
                            Label::new(format!(
                                "Left: {}\nRight: {}",
                                job.folders[0], job.folders[1]
                            ))
                            .wrap(),
                        );
                    });
                    ui.label(diff.summary.describe());
                    ui.label("Applies all included changes, even filtered rows. Skips unresolved files. Replacements move the old file into .rusty-sync-versions on that side.");
                    if *watch {
                        ui.colored_label(t.warning, format!("Authorizes future additions and versioned updates every {} seconds until paused or closed.", job.interval));
                        "Apply and watch"
                    } else {
                        "Apply once"
                    }
                }
                Confirm::Forget(job) => {
                    ui.label(format!("Remove “{}” from your jobs? Neither folder, its versions nor existing baseline files are removed.", job.name));
                    "Remove job"
                }
                Confirm::ReplaceDraft(_) => {
                    ui.label("Discard unsaved edits and open the new setup?");
                    "Discard edits"
                }
            };
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel").clicked();
                accept = suite::primary(ui, t, label).clicked();
                accept || cancel
            })
            .inner
        });
        if close {
            let command = self.confirm.take().unwrap();
            if !accept {
                return;
            }
            match command {
                Confirm::Apply(watch) => {
                    if let Some(diff) = self.diff.take() {
                        self.submit(Request::Apply(diff.review, watch));
                    }
                }
                Confirm::Forget(job) => {
                    if let Err(e) = self.catalog.forget(&self.shell.dir, job.id) {
                        self.error = Some(format!("{e:#}"));
                    } else {
                        if self.draft.id == job.id {
                            self.draft = Job::default();
                            self.dirty = false;
                        }
                        self.diff = None;
                        self.selected = self.catalog.jobs.first().map(|j| j.id);
                    }
                }
                Confirm::ReplaceDraft(job) => {
                    self.dirty = false;
                    self.replace_draft(job);
                }
            }
        }
    }

    fn drop_inputs(&mut self, paths: Vec<PathBuf>, busy: bool) {
        if paths.is_empty() {
            return;
        }
        if busy || self.confirm.is_some() || self.error.is_some() {
            self.shell
                .notice("Finish the current request, then drop the folders again.");
        } else if paths.len() > 2 {
            self.shell
                .notice("Drop one or two folders at a time. Nothing changed.");
        } else {
            self.submit(Request::Draft(paths));
        }
    }
}

impl eframe::App for SyncApp {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.accept_results();
        self.shell
            .nav(ctx, &mut self.page, PAGES, "Ctrl+B   Sidebar");
        let t = self.shell.t;
        let status = self.runner.as_ref().map(Runner::status).unwrap_or_default();
        let busy = status.running.is_some() || self.runner.as_ref().is_some_and(|r| r.pending);
        self.drop_inputs(suite::dropped(ctx), busy);
        if busy || !status.timers.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(if busy { 120 } else { 1000 }));
        }
        suite::body(t).show(ctx, |ui| {
            if let Some(error) = &self.load_error {
                ui.colored_label(t.danger, error);
                return;
            }
            if let Some(work) = &status.running {
                let p = work.monitor.progress.lock().unwrap().clone();
                suite::panel(ui, t, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if ui
                            .add_enabled(
                                !work.monitor.stop.load(Ordering::Relaxed),
                                Button::new("Cancel"),
                            )
                            .clicked()
                        {
                            work.cancel();
                        }
                        ui.add(
                            Label::new(format!(
                                "{}  ·  {} entries  ·  {} processed",
                                work.task,
                                p.entries,
                                suite::bytes(p.bytes)
                            ))
                            .truncate(),
                        );
                    });
                    ui.add(Label::new(suite::small(t, &p.action)).truncate())
                        .on_hover_text(&p.action);
                    if p.total > 0 {
                        suite::meter(ui, t, p.done as f32 / p.total as f32, t.accent);
                    }
                });
            } else if self.page != ACTIVITY
                && let Some(log) = status.logs.front().filter(|l| l.failed)
            {
                ui.horizontal(|ui| {
                    if ui.button("View activity").clicked() {
                        self.page = ACTIVITY;
                    }
                    ui.add(
                        Label::new(
                            RichText::new(format!("{} · {}", log.task, log.detail)).color(t.danger),
                        )
                        .truncate(),
                    );
                });
            }
            match self.page {
                JOBS => self.jobs(ui, &status, busy),
                SETUP => self.setup(ui, &status, busy),
                REVIEW => self.review(ui, busy),
                _ => self.activity(ui, &status),
            }
        });
        self.dialogs(ctx);
        self.shell.finish(ctx);
    }
}
