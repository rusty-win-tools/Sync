using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly DispatcherTimer syncTimer = new() { Interval = TimeSpan.FromMilliseconds(300) };

    partial void OnPreviewClosed() => syncTimer.Stop();

    private void BuildPages() => new SyncExperience(this).Build();

    private sealed class SyncExperience(MainWindow host)
    {
        private readonly SyncTable jobs = new("Saved folder jobs",
            ("Job", 2, false), ("Direction", 1.3, false), ("Status", 1, false));
        private readonly StackPanel jobWorkspace = Stack();
        private readonly Border noJobs = RustyUi.Empty("\uE8B7", "Choose two folders",
            "Choose New job or drop one or two local folders to start a draft. Save without scanning, then compare when both folders are available.");
        private readonly TextBlock jobCount = Heading("Saved jobs");
        private readonly TextBlock jobTitle = Heading("Loading jobs…");
        private readonly TextBlock jobLeft = Body();
        private readonly TextBlock jobRight = Body();
        private readonly TextBlock jobMode = Note();
        private readonly TextBlock jobResult = Body();
        private readonly StackPanel lastResult = Stack();
        private readonly StackPanel jobActions = Stack();
        private readonly StackPanel pausedActions = Stack();
        private readonly StackPanel watchActions = Stack();
        private readonly StackPanel watchPanel = Stack();
        private readonly TextBlock watchStatus = Body();
        private readonly TextBlock watchProgress = Body();
        private readonly TextBlock draftNotice = Body();
        private readonly TextBlock setupTitle = Heading("New folder job");
        private readonly TextBox name = new() { Header = "Job name", MaxLength = 512 };
        private readonly TextBox left = new() { PlaceholderText = "Local or mapped folder", MaxLength = 4096 };
        private readonly TextBox right = new() { PlaceholderText = "A different existing folder", MaxLength = 4096 };
        private readonly ComboBox mode = new()
        {
            Header = "Direction", ItemsSource = new[] { "Left → right", "Two-way" }, SelectedIndex = 0,
            HorizontalAlignment = HorizontalAlignment.Stretch
        };
        private readonly TextBlock directionHelp = Body();
        private readonly TextBox interval = new() { Header = "Watch interval in seconds", MaxLength = 5 };
        private readonly TextBox rules = new() { Header = "Exclude names or paths · one glob per line", AcceptsReturn = true, MaxLength = 8192, MinHeight = 128, MaxHeight = 235, TextWrapping = TextWrapping.Wrap };
        private readonly ContentControl form = new() { IsEnabled = false, HorizontalContentAlignment = HorizontalAlignment.Stretch };
        private readonly TextBlock phase = Heading("Review before copying");
        private readonly TextBlock explanation = Body("Choose a saved job and review changes. No files are copied until you approve a plan.");
        private readonly TextBlock progressNote = Body();
        private readonly StackPanel recoveryResult = Stack();
        private readonly ProgressBar progress = new() { IsIndeterminate = true };
        private readonly StackPanel working = Stack();
        private readonly StackPanel planBody = Stack();
        private readonly ContentControl watchOption = new();
        private readonly TextBlock watchHelp = Note();
        private readonly TextBlock summary = Body();
        private readonly TextBlock toRight = RustyUi.Cell("", true);
        private readonly TextBlock toLeft = RustyUi.Cell("", true);
        private readonly TextBlock identical = RustyUi.Cell("", true);
        private readonly TextBlock excluded = RustyUi.Cell("", true);
        private readonly TextBlock omitted = RustyUi.Cell("", true);
        private readonly TextBlock resolved = RustyUi.Cell("", true);
        private readonly TextBox search = new() { PlaceholderText = "Filter relative paths (Ctrl+F)", MaxLength = 500 };
        private readonly ComboBox category = new() { ItemsSource = new[] { "All", "Copies", "Conflicts", "Unresolved", "Kept" }, SelectedIndex = 0 };
        private readonly SyncTable changes = new("Compared files and folders",
            ("Relative path", 2.8, false), ("Action", 1, false));
        private readonly StackPanel comparison = Stack();
        private readonly Border noChanges = RustyUi.Empty("\uE73E", "No changes",
            "Apply once to record the baseline without copying files.");
        private readonly Border noMatches = RustyUi.Empty("\uE721", "No matching changes",
            "Clear the filters to see the full comparison. Other changes are still included.");
        private readonly TextBlock range = Note();
        private readonly TextBlock decision = Heading("");
        private readonly TextBlock selectedPath = Body();
        private readonly TextBlock reason = Body();
        private readonly SideEvidence leftEvidence = new();
        private readonly SideEvidence rightEvidence = new();
        private readonly StackPanel choices = Stack();
        private readonly StackPanel selection = Stack();
        private readonly Button previous = IconButton("\uE76B", "Previous page of changes");
        private readonly Button next = IconButton("\uE76C", "Next page of changes");
        private readonly TextBlock activityNote = Body("Activity is stored locally and can include file paths.");
        private readonly TextBox activityQuery = new() { PlaceholderText = "Search activity" };
        private readonly CheckBox errorsOnly = new() { Content = "Failures only" };
        private readonly SyncTable events = new("Recent sync activity",
            ("Task", 2, false), ("Result", 1, false), ("Time", 2.1, true));
        private readonly StackPanel activityWorkspace = Stack();
        private readonly Border noEvents = RustyUi.Empty("\uE81C", "No activity yet",
            "Reviews, copies and scheduled checks appear here after they finish.");
        private readonly Border noEventsMatch = RustyUi.Empty("\uE721", "No matching activity",
            "Clear the search or turn off Failures only to see other runs.");
        private readonly TextBlock eventTitle = Heading("");
        private readonly TextBlock eventTime = Note();
        private readonly TextBlock eventDetail = Body();
        private readonly ScrollViewer history = new();
        private readonly ScrollViewer reviewPage = new();
        private JsonElement defaults, draft, plan;
        private JsonElement[] catalog = [], items = [], log = [], visibleLog = [];
        private Dictionary<long, long> schedules = [];
        private string versions = "";
        private long selectedJob, scheduleRevision = -1, activeWatch, engineInstance;
        private bool loadingDraft, dirty, busy, polling, changingPlan, saving, readingInput;

        private static StackPanel Stack(params UIElement[] children)
        {
            var result = new StackPanel { Spacing = 10 };
            foreach (var child in children) result.Children.Add(child);
            return result;
        }

        private static TextBlock Note(string text = "")
        {
            var note = Caption(text);
            note.TextWrapping = TextWrapping.Wrap;
            note.TextTrimming = TextTrimming.None;
            return note;
        }

        private static TextBlock Body(string text = "") => new()
        {
            Text = text, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap,
        };

        private sealed class SyncTable
        {
            private string[][] data = [];
            internal ListView Rows { get; } = new()
            {
                SelectionMode = ListViewSelectionMode.Single, ItemContainerStyle = StyleFor("ResultItem"), MaxHeight = 350
            };
            internal StackPanel Panel { get; }

            internal SyncTable(string name, params (string Title, double Weight, bool Numeric)[] columns)
            {
                AutomationProperties.SetName(Rows, name);
                Grid Line(string[] cells, bool header) => RustyUi.Cells(columns.Select((column, index) =>
                {
                    var text = RustyUi.Cell(cells[index], column.Numeric, header);
                    if (!header) text.FontSize = 13;
                    return ((FrameworkElement)text, column.Weight);
                }).ToArray());
                var header = RustyUi.Inset(Line(columns.Select(c => c.Title).ToArray(), true));
                header.Padding = new Thickness(12, 6, 14, 6);
                Panel = Stack(header, Rows);
                Panel.Spacing = 2;
                Panel.Visibility = Visibility.Collapsed;
                Rows.ContainerContentChanging += (_, args) =>
                {
                    if (args.InRecycleQueue || args.ItemIndex < 0 || args.ItemIndex >= data.Length) return;
                    string[] cells = data[args.ItemIndex];
                    args.ItemContainer.Content = Line(cells, false);
                    string label = string.Join("   ·   ", columns.Select((c, i) => $"{c.Title}: {cells[i]}"));
                    AutomationProperties.SetName(args.ItemContainer, label);
                    ToolTipService.SetToolTip(args.ItemContainer, label);
                    args.Handled = true;
                };
            }

            internal void Bind(string[][] items)
            {
                data = items;
                Rows.ItemsSource = items.Select(cells => string.Join("   ·   ", cells)).ToArray();
                Panel.Visibility = ShowIf(items.Length > 0);
            }

            internal void SizeTo(ScrollViewer page, double reservedHeight) =>
                page.SizeChanged += (_, args) => Rows.MaxHeight = Math.Clamp(args.NewSize.Height - reservedHeight, 230, 700);
        }

        private sealed class SideEvidence
        {
            internal readonly TextBlock Size = Field();
            internal readonly TextBlock Modified = Field();
            internal readonly TextBlock Hash = Field();

            private static TextBlock Field()
            {
                var text = RustyUi.Cell("", numeric: true);
                text.FontSize = 13;
                text.TextWrapping = TextWrapping.Wrap;
                text.TextTrimming = TextTrimming.None;
                text.IsTextSelectionEnabled = true;
                return text;
            }

            internal void Show(JsonElement entry)
            {
                bool missing = entry.ValueKind == JsonValueKind.Null;
                Size.Text = missing ? "Missing" : Text(entry, "size");
                Modified.Text = missing ? "—" : Text(entry, "modified");
                string hash = missing ? "" : Text(entry, "hash");
                Hash.Text = hash.Length == 0 ? "—" : $"{hash[..Math.Min(hash.Length, 16)]}…";
                ToolTipService.SetToolTip(Hash, hash.Length > 0 ? hash : null);
                AutomationProperties.SetName(Hash, hash.Length > 0 ? $"SHA-256: {hash}" : "No file hash");
            }
        }

        private static string Text(JsonElement item, string field) => item.GetProperty(field).GetString() ?? "";
        private static long Number(JsonElement item, string field) => item.GetProperty(field).GetInt64();
        private static bool Flag(JsonElement item, string field) => item.GetProperty(field).GetBoolean();
        private static string Folder(JsonElement item, int side) => item.GetProperty("folders")[side].GetString() ?? "";
        private static string Direction(JsonElement item) => Text(item, "mode") == "Forward" ? "Left → right" : "Two-way";
        private static string Pair(JsonElement job) => $"Left: {Folder(job, 0)}\nRight: {Folder(job, 1)}";
        private bool HasPlan => plan.ValueKind == JsonValueKind.Object;
        private bool Decisions => HasPlan && (Number(plan, "resolved") + Number(plan, "omitted") > 0);
        private JsonElement SelectedJob => jobs.Rows.SelectedIndex >= 0 && jobs.Rows.SelectedIndex < catalog.Length
            ? catalog[jobs.Rows.SelectedIndex] : throw new InvalidOperationException("Select a job first.");
        private JsonElement SelectedRow => changes.Rows.SelectedIndex >= 0 && changes.Rows.SelectedIndex < items.Length
            ? items[changes.Rows.SelectedIndex] : throw new InvalidOperationException("Select a change first.");
        private Button Action(string text, Func<Task> operation, bool primary = false) => host.ActionButton(text, operation, primary);

        private void EnsureIdle()
        {
            if (busy || saving || changingPlan || readingInput)
                throw new InvalidOperationException("Wait for the current operation or cancel the running task in Review.");
            if (activeWatch != 0) throw new InvalidOperationException("Wait for the current check or pause it in Jobs.");
        }

        private void EnsurePaused(long id)
        {
            if (schedules.ContainsKey(id)) throw new InvalidOperationException("Pause this job first.");
        }

        private void EnsureSaved(long id)
        {
            if (dirty && Number(draft, "id") == id)
                throw new InvalidOperationException("This job has unsaved edits. Save or discard them in Set up before continuing.");
        }

        private Task Copy(string path)
        {
            var data = new DataPackage();
            data.SetText(path);
            if (!Clipboard.SetContentWithOptions(data, new ClipboardContentOptions { IsAllowedInHistory = false, IsRoamable = false }))
                throw new InvalidOperationException("Clipboard busy. Try again.");
            host.Notify("Path copied.");
            return Task.CompletedTask;
        }

        private async Task BeforeSetup()
        {
            if (defaults.ValueKind == JsonValueKind.Object) return;
            var result = await host.CallAsync(new { op = "defaults" });
            if (defaults.ValueKind == JsonValueKind.Object) return;
            defaults = result.GetProperty("job");
            versions = Text(result, "versions");
            Fill(defaults);
            UpdateForm();
        }

        private void Fill(JsonElement job)
        {
            loadingDraft = true;
            draft = job;
            name.Text = Text(job, "name");
            left.Text = Folder(job, 0);
            right.Text = Folder(job, 1);
            mode.SelectedIndex = Text(job, "mode") == "Both" ? 1 : 0;
            interval.Text = Number(job, "interval").ToString();
            rules.Text = Text(job, "excludes");
            dirty = false;
            UpdateTitle();
            loadingDraft = false;
            UpdateForm();
        }

        private void UpdateForm()
        {
            if (draft.ValueKind != JsonValueKind.Object) return;
            bool watching = schedules.ContainsKey(Number(draft, "id"));
            form.IsEnabled = !watching && !saving && !readingInput;
            draftNotice.Text = watching ? "This job is being watched. Pause it in Jobs before editing." : "";
            draftNotice.Visibility = ShowIf(watching);
        }

        private void UpdateTitle()
        {
            setupTitle.Text = dirty ? "Unsaved job changes" :
                Number(draft, "id") == 0 ? "New folder job" : $"Edit {name.Text}";
            directionHelp.Text = mode.SelectedIndex == 1
                ? "New files and one-sided edits travel both ways. Missing or conflicting copies need review."
                : "Copy from left only. Extra right-side files stay in place. Review edits on the right.";
        }

        private async Task ReceiveFolders(string[] paths)
        {
            EnsureIdle();
            readingInput = true;
            UpdateForm();
            try
            {
                var proposed = await host.CallAsync(new { op = "draft", paths });
                await BeforeSetup();
                if (dirty && !await host.ConfirmAsync("Replace this draft?",
                    $"{Pair(proposed)}\n\nUnsaved job edits will be lost. No job will be saved or started.", "Replace")) return;
                Fill(defaults);
                name.Text = Text(proposed, "name");
                left.Text = Folder(proposed, 0);
                right.Text = Folder(proposed, 1);
                dirty = true;
                UpdateTitle();
                host.GoTo(1);
                host.Notify("New draft only. Check the folder order and direction before saving.");
            }
            finally
            {
                readingInput = false;
                UpdateForm();
            }
        }

        private async Task Discard()
        {
            EnsureIdle();
            if (dirty && await host.ConfirmAsync("Discard changes?", "Restore this draft’s last saved settings.", "Discard"))
                Fill(draft);
        }

        private async Task Edit(bool create)
        {
            EnsureIdle();
            await BeforeSetup();
            if (!create) EnsurePaused(Number(SelectedJob, "id"));
            if (dirty && !await host.ConfirmAsync("Replace this draft?", "Unsaved job edits will be lost.", "Replace")) return;
            Fill(create ? defaults : SelectedJob);
            host.GoTo(1);
        }

        private void ShowJob()
        {
            bool selected = jobs.Rows.SelectedIndex >= 0 && jobs.Rows.SelectedIndex < catalog.Length;
            jobActions.Visibility = jobMode.Visibility = ShowIf(selected);
            if (!selected)
            {
                jobTitle.Text = "Select a saved job";
                lastResult.Visibility = Visibility.Collapsed;
                return;
            }
            var job = SelectedJob;
            selectedJob = Number(job, "id");
            jobTitle.Text = Text(job, "name");
            jobLeft.Text = Folder(job, 0);
            jobRight.Text = Folder(job, 1);
            int patterns = Text(job, "excludes").Split('\n', StringSplitOptions.RemoveEmptyEntries).Length;
            bool watching = schedules.TryGetValue(selectedJob, out long due);
            string status = watching ? activeWatch == selectedJob ? "Checking now" : $"Next check in {due:N0}s" : "Paused";
            jobMode.Text = $"{Direction(job)}   ·   {patterns} exclusion rules   ·   Every {Number(job, "interval"):N0}s   ·   {status}";
            pausedActions.Visibility = ShowIf(!watching);
            watchActions.Visibility = ShowIf(watching);
            var last = log.FirstOrDefault(item => Text(item, "task").Split(" · ", 2) is [_, var jobName] && jobName == Text(job, "name"));
            jobResult.Text = last.ValueKind == JsonValueKind.Object
                ? $"{Text(last, "time")}   ·   {(Flag(last, "failed") ? "Stopped" : "Last run")}\n{Text(last, "detail")}" : "";
            lastResult.Visibility = ShowIf(jobResult.Text.Length > 0);
        }

        private void DisplayJobs()
        {
            int target = Array.FindIndex(catalog, item => Number(item, "id") == selectedJob);
            jobs.Bind(catalog.Select(item => new[]
            {
                Text(item, "name"), Direction(item), schedules.ContainsKey(Number(item, "id")) ? "Watching" : "Paused"
            }).ToArray());
            jobCount.Text = $"Saved jobs · {catalog.Length}/64";
            jobWorkspace.Visibility = ShowIf(catalog.Length > 0);
            noJobs.Visibility = ShowIf(catalog.Length == 0);
            jobs.Rows.SelectedIndex = target >= 0 ? target : catalog.Length > 0 ? 0 : -1;
            if (jobs.Rows.SelectedItem is { } selected) jobs.Rows.ScrollIntoView(selected);
            ShowJob();
        }

        private async Task LoadJobs()
        {
            await BeforeSetup();
            var data = await host.CallAsync(new { op = "jobs" });
            catalog = data.EnumerateArray().ToArray();
            DisplayJobs();
            await ReadSchedules();
        }

        private async Task Forget()
        {
            EnsureIdle();
            var job = SelectedJob;
            long id = Number(job, "id");
            EnsurePaused(id);
            bool editing = Number(draft, "id") == id;
            if (!await host.ConfirmAsync($"Remove {Text(job, "name")}?", "Only the job definition and its current review will be removed. Baselines, saved versions and files stay on disk." +
                (editing && dirty ? " Unsaved edits to this job will be discarded." : ""), "Remove")) return;
            saving = true;
            form.IsEnabled = false;
            try
            {
                await host.CallAsync(new { op = "forget", id, confirmed = true });
                if (editing) Fill(defaults);
                if (HasPlan && Number(plan.GetProperty("job"), "id") == id) ResetPlan();
                await LoadJobs();
            }
            finally
            {
                saving = false;
                UpdateForm();
            }
        }

        private async Task<bool> MayReplacePlan() => !Decisions || await host.ConfirmAsync("Replace current comparison?",
            "Conflict choices and skipped files belong to this review only. Your files will not change.", "Replace");

        private async Task Save(bool review)
        {
            EnsureIdle();
            EnsurePaused(Number(draft, "id"));
            if (!int.TryParse(interval.Text, out int seconds) || seconds is < 10 or > 86400)
                throw new InvalidOperationException("Choose a watch interval of 10 to 86,400 seconds.");
            if (!await MayReplacePlan()) return;
            var job = new
            {
                id = Number(draft, "id"), name = name.Text.Trim(), folders = new[] { left.Text, right.Text },
                mode = mode.SelectedIndex == 1 ? "Both" : "Forward", interval = seconds,
                excludes = rules.Text.ReplaceLineEndings("\n"),
            };
            saving = true;
            form.IsEnabled = false;
            try
            {
                var saved = await host.CallAsync(new { op = "save", job });
                selectedJob = Number(saved, "id");
                int index = Array.FindIndex(catalog, item => Number(item, "id") == job.id);
                if (index >= 0) catalog[index] = saved;
                else catalog = [.. catalog, saved];
                DisplayJobs();
                Fill(saved);
                ResetPlan();
            }
            finally
            {
                saving = false;
                UpdateForm();
            }
            if (review) await StartReview(selectedJob);
            else
            {
                host.GoTo(0);
                host.Notify("Job saved. No folders were scanned.", InfoBarSeverity.Success);
            }
        }

        private async Task Pick(TextBox input)
        {
            EnsureIdle();
            readingInput = true;
            UpdateForm();
            try
            {
                var path = await host.OpenFolderAsync();
                if (path != null) input.Text = (await host.CallAsync(new { op = "folder", path })).GetString() ?? "";
            }
            finally
            {
                readingInput = false;
                UpdateForm();
                MarkEdited();
            }
        }

        private async Task Recover()
        {
            EnsureIdle();
            var job = SelectedJob;
            long id = Number(job, "id");
            EnsureSaved(id);
            if (schedules.Count > 0) throw new InvalidOperationException("Pause all jobs before recovering a version.");
            if (!await MayReplacePlan()) return;
            readingInput = true;
            UpdateForm();
            JsonElement approval = default;
            bool submitted = false;
            try
            {
                string? file = await host.OpenFileAsync();
                if (file == null) return;
                string? folder = await host.OpenFolderAsync();
                if (folder == null) return;
                approval = await host.CallAsync(new { op = "version", id, file, folder });
                string details = $"Archived file: {Text(approval, "file")}\n{Text(approval, "size")}   ·   Modified {Text(approval, "modified")}\n\n" +
                    $"New file: {Text(approval, "target")}\n\nThis is a separate .recovered copy. Neither job folder, the archive nor any existing file will be changed.";
                if (!await host.ConfirmAsync("Recover a separate copy?", details, "Create copy")) return;
                readingInput = false;
                await Begin(new { op = "recover", approval, confirmed = true }, "Recovering a previous version",
                    "The copy will be verified before it appears. No job files will be replaced.");
                submitted = true;
            }
            finally
            {
                readingInput = false;
                UpdateForm();
                if (!submitted && approval.ValueKind == JsonValueKind.Object)
                    await host.CallAsync(new { op = "discardVersion", token = Number(approval, "token") });
            }
        }

        private void MarkEdited()
        {
            if (loadingDraft || !form.IsEnabled) return;
            dirty = name.Text != Text(draft, "name") || left.Text != Folder(draft, 0) || right.Text != Folder(draft, 1) ||
                (mode.SelectedIndex == 1) != (Text(draft, "mode") == "Both") ||
                interval.Text != Number(draft, "interval").ToString() ||
                rules.Text.ReplaceLineEndings("\n") != Text(draft, "excludes").ReplaceLineEndings("\n");
            UpdateTitle();
        }

        private void ResetPlan()
        {
            plan = default;
            items = [];
            changes.Bind([]);
            planBody.Visibility = Visibility.Collapsed;
            recoveryResult.Children.Clear();
            recoveryResult.Visibility = Visibility.Collapsed;
            phase.Text = "Review before copying";
            explanation.Text = "Choose a job to compare both folders. Applying requires a separate confirmation.";
            search.Text = "";
            category.SelectedIndex = 0;
        }

        private async Task StartReview(long id)
        {
            EnsureIdle();
            EnsureSaved(id);
            if (!await MayReplacePlan()) return;
            await Begin(new { op = "review", id, pause = schedules.ContainsKey(id) },
                "Reading both folders", "Dry run. Sync hashes included files without writing to either folder.");
        }

        private async Task Apply(bool watch)
        {
            EnsureIdle();
            if (!HasPlan) throw new InvalidOperationException("Review the job first.");
            var job = plan.GetProperty("job");
            long id = Number(job, "id"), revision = Number(plan, "revision"), changes = Number(plan, "changes");
            EnsureSaved(id);
            EnsurePaused(id);
            if (watch && (Number(plan, "unresolved") != 0 || Number(plan, "omitted") != 0))
                throw new InvalidOperationException("Resolve all conflicts and include all copies first.");
            long seconds = Number(job, "interval");
            string body = $"{Pair(job)}\n{Direction(job)}\n\n{Text(plan, "summary")}\n" +
                $"Left → right: {Number(plan, "toRight")}. Right → left: {Number(plan, "toLeft")}.\n" +
                $"Includes filtered-out rows. {Number(plan, "unresolved")} unresolved conflicts and {Number(plan, "omitted")} omitted files will not be copied.\n\n" +
                "Sync rescans before copying, versions replacements, and saves a baseline. Completed copies remain if interrupted.";
            if (watch) body += $"\n\nAlso authorize future non-conflicting additions and versioned updates every {seconds:N0} seconds, while Sync is open, until paused. A conflict or error pauses this job.";
            string title = watch ? $"Apply and watch {Text(job, "name")}?" : $"Apply {Text(job, "name")} once?";
            if (!await host.ConfirmAsync(title, body, watch ? "Apply + watch" : changes == 0 ? "Record baseline" : "Apply once")) return;
            await Begin(new { op = "apply", id, revision, changes, confirmed = true, watch, approvedInterval = watch ? seconds : 0 },
                "Checking the plan again", "No deletions. Replacements are kept in the receiving folder’s version history.");
        }

        private async Task Pause(long? id)
        {
            if (busy) throw new InvalidOperationException("Cancel the current manual task in Review first.");
            await host.CallAsync(new { op = "pause", id, all = id == null });
            host.Notify("Pause requested. A file operation may need to finish first. Completed copies stay in place.");
            await ReadSchedules();
        }

        private void UpdateTimer()
        {
            if (!busy && schedules.Count == 0) { host.syncTimer.Stop(); return; }
            var desired = TimeSpan.FromMilliseconds(busy ? 300 : 1000);
            if (host.syncTimer.Interval != desired) host.syncTimer.Interval = desired;
            host.syncTimer.Start();
        }

        private async Task ReadSchedules()
        {
            var result = await host.CallAsync(new { op = "schedules" });
            long instance = Number(result, "instance");
            if (engineInstance != 0 && instance != engineInstance)
            {
                if (HasPlan) ResetPlan();
                host.Notify("The engine restarted. Schedules are paused. Review again before copying.", InfoBarSeverity.Warning);
                scheduleRevision = -1;
            }
            engineInstance = instance;
            var timers = result.GetProperty("timers").EnumerateArray()
                .ToDictionary(row => Number(row, "id"), row => Number(row, "seconds"));
            bool changed = timers.Count != schedules.Count || timers.Keys.Any(id => !schedules.ContainsKey(id));
            var running = result.GetProperty("active");
            schedules = timers;
            activeWatch = running.ValueKind == JsonValueKind.Object ? Number(running, "id") : 0;
            watchPanel.Visibility = ShowIf(schedules.Count > 0);
            watchStatus.Text = $"{schedules.Count} watching   ·   Checks stop when you pause or close Sync.";
            watchProgress.Text = activeWatch == 0 ? "" :
                $"{Text(running, "task")}   ·   {Text(running, "bytes")} read   ·   {Number(running, "done")}/{Number(running, "total")} copied\n{Text(running, "action")}";
            watchProgress.Visibility = ShowIf(activeWatch != 0);
            UpdateForm();
            UpdateTimer();
            long revision = Number(result, "revision");
            if (scheduleRevision != revision || changed)
            {
                var latest = result.GetProperty("latest");
                if (scheduleRevision >= 0 && latest.ValueKind == JsonValueKind.Object && Flag(latest, "failed") &&
                    Text(latest, "task").StartsWith("Continuous ·", StringComparison.Ordinal))
                    host.Notify($"{Text(latest, "task")} paused. Check Activity before reviewing again.", InfoBarSeverity.Warning);
                scheduleRevision = revision;
                await LoadActivity();
            }
            if (changed) DisplayJobs();
            else ShowJob();
        }

        private async Task Begin(object request, string title, string description)
        {
            EnsureIdle();
            busy = true;
            try { await host.CallAsync(request); }
            catch { busy = false; throw; }
            ResetPlan();
            phase.Text = title;
            explanation.Text = description;
            progressNote.Text = "Preparing…";
            progress.IsIndeterminate = true;
            working.Visibility = Visibility.Visible;
            host.GoTo(2);
            reviewPage.ChangeView(null, 0, null);
            UpdateTimer();
        }

        private async Task Cancel()
        {
            if (!busy) return;
            await host.CallAsync(new { op = "cancel" });
            host.Notify("Cancellation requested. A Windows file operation may need to finish first.");
        }

        private void Finish()
        {
            busy = false;
            working.Visibility = Visibility.Collapsed;
            UpdateTimer();
        }

        private async Task Poll()
        {
            if (polling) return;
            polling = true;
            try
            {
                if (!busy)
                {
                    await ReadSchedules();
                    return;
                }
                var result = await host.CallAsync(new { op = "poll" });
                switch (Text(result, "stage"))
                {
                    case "queued": return;
                    case "running":
                        long total = Number(result, "total"), done = Number(result, "done");
                        progress.IsIndeterminate = total == 0;
                        if (total > 0) progress.Value = 100.0 * done / total;
                        phase.Text = Text(result, "task");
                        progressNote.Text = $"{Text(result, "action")}\n{Number(result, "entries"):N0} entries   ·   {Text(result, "bytes")} read" +
                            (total > 0 ? $"   ·   {done:N0} of {total:N0} completed" : "");
                        return;
                    case "reviewed":
                        Finish();
                        Display(result.GetProperty("view"));
                        host.Notify("Dry run ready. Open Review to inspect changes.", InfoBarSeverity.Success);
                        break;
                    case "applied":
                        Finish();
                        bool watching = Flag(result, "watching");
                        phase.Text = watching ? "Watching while Sync is open" : "Applied once";
                        explanation.Text = Text(result, "summary") + (watching ?
                            "\nUse Jobs to check progress or pause. Sync never resumes a schedule on its own at launch." : "\nRun a new review before copying again.");
                        host.Notify(watching ? "Sync completed. Watching started." : "Sync completed. Check Activity for the summary.", InfoBarSeverity.Success);
                        break;
                    case "recovered":
                        Finish();
                        string path = Text(result, "path");
                        phase.Text = "Verified recovery copy";
                        explanation.Text = $"{path}\nSHA-256   {Text(result, "hash")}\nInspect the copy separately. Review the job again after making any manual changes.";
                        recoveryResult.Children.Add(Action("Copy recovered path", () => Copy(path)));
                        recoveryResult.Visibility = Visibility.Visible;
                        host.Notify("Recovery copy created. Both job folders are unchanged.", InfoBarSeverity.Success);
                        break;
                    default:
                        throw new InvalidOperationException("Worker stopped. Check both destinations and review again.");
                }
                await ReadSchedules();
            }
            catch
            {
                if (busy)
                {
                    Finish();
                    phase.Text = "Task stopped";
                    explanation.Text = "Check Activity and both folders before retrying. Completed copies and older versions are kept.";
                    if (history.Visibility == Visibility.Visible) await LoadActivity();
                }
                throw;
            }
            finally { polling = false; }
        }

        private void Inspect()
        {
            choices.Children.Clear();
            if (changes.Rows.SelectedIndex < 0 || changes.Rows.SelectedIndex >= items.Length)
            {
                selection.Visibility = Visibility.Collapsed;
                return;
            }
            var row = SelectedRow;
            long index = Number(row, "index");
            decision.Text = Text(row, "label");
            selectedPath.Text = Text(row, "path");
            reason.Text = Text(row, "reason");
            reason.Visibility = ShowIf(reason.Text.Length > 0);
            leftEvidence.Show(row.GetProperty("left"));
            rightEvidence.Show(row.GetProperty("right"));
            var buttons = RustyUi.Toolbar();
            if (Flag(row, "conflict"))
            {
                if (Flag(row, "canLeft")) buttons.Children.Add(Action(row.GetProperty("right").ValueKind == JsonValueKind.Null
                    ? "Restore right from left →" : "Use left →", () => Decide(index, "left")));
                if (Flag(row, "canRight")) buttons.Children.Add(Action(row.GetProperty("left").ValueKind == JsonValueKind.Null
                    ? "← Restore left from right" : "← Use right", () => Decide(index, "right")));
                buttons.Children.Add(Action("Skip conflict", () => Decide(index, "skip")));
            }
            if (Flag(row, "optional"))
            {
                bool skipped = Flag(row, "omitted");
                buttons.Children.Add(Action(skipped ? "Include this file" : "Skip this file once",
                    () => Decide(index, skipped ? "include" : "omit")));
            }
            if (buttons.Children.Count > 0) choices.Children.Add(buttons);
            choices.Visibility = ShowIf(buttons.Children.Count > 0);
            selection.Visibility = Visibility.Visible;
        }

        private void Display(JsonElement result, long keep = -1)
        {
            plan = result;
            planBody.Visibility = Visibility.Visible;
            var job = plan.GetProperty("job");
            string stage = Flag(plan, "first") ? "First comparison" : "Dry run";
            phase.Text = $"{Text(job, "name")}   ·   {stage}";
            explanation.Text = $"{Text(plan, "mode")}\n{Pair(job)}";
            summary.Text = Text(plan, "summary");
            toRight.Text = $"{Number(plan, "toRight"):N0}";
            toLeft.Text = $"{Number(plan, "toLeft"):N0}";
            identical.Text = $"{Number(plan, "equal"):N0}";
            excluded.Text = $"{Number(plan, "excluded"):N0}";
            omitted.Text = $"{Number(plan, "omitted"):N0}";
            resolved.Text = $"{Number(plan, "resolved"):N0}";
            bool eligible = Flag(plan, "local") && Number(plan, "omitted") == 0 && Number(plan, "unresolved") == 0;
            watchOption.IsEnabled = eligible;
            watchHelp.Text = !Flag(plan, "local") ? "Use Apply once. Only local disks are eligible for watching." : eligible
                ? $"Apply + watch requires separate authorization for future copies every {Number(job, "interval"):N0} seconds."
                : "Include skipped copies and resolve every conflict to enable watching. Apply once still skips them.";
            items = plan.GetProperty("items").EnumerateArray().ToArray();
            changes.Bind(items.Select(item => new[] { Text(item, "path"), Text(item, "label") }).ToArray());
            long visible = Number(plan, "visible"), start = Number(plan, "offset");
            int selected = Array.FindIndex(items, item => Number(item, "index") == keep);
            changes.Rows.SelectedIndex = selected < 0 && items.Length > 0 ? 0 : selected;
            comparison.Visibility = ShowIf(items.Length > 0);
            noChanges.Visibility = ShowIf(Number(plan, "total") == 0);
            noMatches.Visibility = ShowIf(visible == 0 && Number(plan, "total") > 0);
            previous.Visibility = next.Visibility = ShowIf(visible > Number(plan, "page"));
            previous.IsEnabled = start > 0;
            next.IsEnabled = start + items.Length < visible;
            range.Text = visible == 0 ? "" : $"{start + 1:N0}–{start + items.Length:N0} of {visible:N0} matching changes";
            if (changes.Rows.SelectedItem is { } row) changes.Rows.ScrollIntoView(row);
            Inspect();
        }

        private async Task Query(int move = 0, long index = -1, string? choice = null)
        {
            if (!HasPlan || changingPlan || busy) return;
            changingPlan = true;
            try
            {
                var job = plan.GetProperty("job");
                long offset = move == 0 && choice == null ? 0 : Math.Max(0, Number(plan, "offset") + move * Number(plan, "page"));
                var result = await host.CallAsync(new
                {
                    op = choice == null ? "view" : "choose", id = Number(job, "id"), revision = Number(plan, "revision"),
                    index, choice, offset, category = category.SelectedItem as string, query = search.Text,
                });
                Display(result, index);
            }
            finally { changingPlan = false; }
        }

        private Task Decide(long index, string choice) => Query(0, index, choice);

        private void ShowEvent()
        {
            int index = events.Rows.SelectedIndex;
            if (index < 0 || index >= visibleLog.Length)
            {
                eventTitle.Text = "Select a run";
                eventTime.Text = eventDetail.Text = "";
                return;
            }
            var entry = visibleLog[index];
            eventTitle.Text = Text(entry, "task");
            eventTime.Text = $"{Text(entry, "time")}   ·   {(Flag(entry, "failed") ? "Stopped" : "Finished")}";
            eventDetail.Text = Text(entry, "detail");
        }

        private void FilterActivity()
        {
            string query = activityQuery.Text.Trim();
            int selected = events.Rows.SelectedIndex;
            string? keep = selected >= 0 && selected < visibleLog.Length ? visibleLog[selected].GetRawText() : null;
            visibleLog = log.Where(entry => (errorsOnly.IsChecked != true || Flag(entry, "failed")) &&
                (Text(entry, "time") + " " + Text(entry, "task") + " " + Text(entry, "detail")).Contains(query, StringComparison.OrdinalIgnoreCase)).ToArray();
            events.Bind(visibleLog.Select(entry => new[]
            {
                Text(entry, "task"), Flag(entry, "failed") ? "Stopped" : "Finished", Text(entry, "time")
            }).ToArray());
            activityWorkspace.Visibility = ShowIf(visibleLog.Length > 0);
            noEvents.Visibility = ShowIf(log.Length == 0);
            noEventsMatch.Visibility = ShowIf(log.Length > 0 && visibleLog.Length == 0);
            int match = keep == null ? -1 : Array.FindIndex(visibleLog, entry => entry.GetRawText() == keep);
            events.Rows.SelectedIndex = match >= 0 ? match : visibleLog.Length > 0 ? 0 : -1;
            if (events.Rows.SelectedItem is { } row) events.Rows.ScrollIntoView(row);
            ShowEvent();
        }

        private async Task LoadActivity()
        {
            var data = await host.CallAsync(new { op = "activity" });
            log = data.GetProperty("rows").EnumerateArray().ToArray();
            string error = Text(data, "error");
            activityNote.Text = error.Length > 0 ? error : $"{log.Length} of 300 records · Stored locally and may include folder paths.";
            FilterActivity();
        }

        private async Task<bool> CanClose()
        {
            if (busy)
            {
                if (await host.ConfirmAsync("A sync task is running", "Cancel at the next safe point? Completed copies stay in place. Close again when the task stops.", "Request cancellation"))
                    await Cancel();
                return false;
            }
            if (saving || changingPlan || readingInput) return false;
            if (schedules.Count == 0 && !dirty && !Decisions) return true;
            if (!await host.ConfirmAsync(schedules.Count > 0 ? "Stop watching and close Sync?" : "Discard unsaved changes?",
                (schedules.Count > 0 ? "All schedules stop. Completed copies remain and saved jobs reopen paused.\n" : "") +
                "Unsaved job edits and review decisions will be lost.", "Close Sync")) return false;
            if (schedules.Count > 0) await host.CallAsync(new { op = "pause", all = true });
            return true;
        }

        private FrameworkElement BuildJobs()
        {
            jobs.Rows.SelectionChanged += (_, _) => ShowJob();
            jobTitle.TextWrapping = TextWrapping.Wrap;
            pausedActions.Children.Add(RustyUi.Toolbar(Action("Review changes", () => StartReview(Number(SelectedJob, "id")), true),
                Action("Edit", () => Edit(false)), Action("Remove job", Forget)));
            pausedActions.Children.Add(new Expander
            {
                Header = "Recover a previous version",
                Content = Stack(Body("For local disks, pause all jobs. Choose a file in this job’s .rusty-sync-versions folder, then choose a separate destination outside the pair. Verify the new .recovered copy before using it."),
                    Action("Choose archived file…", Recover)),
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
            });
            watchActions.Children.Add(RustyUi.Toolbar(Action("Pause & review", () => StartReview(Number(SelectedJob, "id")), true),
                Action("Pause this job", () => Pause(Number(SelectedJob, "id")))));
            watchPanel.Children.Add(Card(Stack(RustyUi.Toolbar(Action("Pause all", () => Pause(null)), watchStatus), watchProgress)));
            watchPanel.Visibility = Visibility.Collapsed;
            jobActions.Children.Add(RustyUi.Inset(Stack(
                RustyUi.Cells((Note("Left"), .5), (jobLeft, 3)),
                RustyUi.Cells((Note("Right"), .5), (jobRight, 3)))));
            jobActions.Children.Add(pausedActions);
            jobActions.Children.Add(watchActions);
            jobActions.Children.Add(RustyUi.Toolbar(Action("Copy left versions path", () => Copy(Path.Combine(Folder(SelectedJob, 0), versions))),
                Action("Copy right versions path", () => Copy(Path.Combine(Folder(SelectedJob, 1), versions)))));
            jobActions.Visibility = Visibility.Collapsed;
            lastResult.Children.Add(RustyUi.Inset(new ScrollViewer { Content = jobResult, MaxHeight = 130 }));
            lastResult.Visibility = noJobs.Visibility = Visibility.Collapsed;
            var list = Card(Stack(jobCount, jobs.Panel, Note("Drop one or two local folders here to start a new draft.")));
            var selected = Card(Stack(jobTitle, jobMode, jobActions, lastResult));
            list.VerticalAlignment = selected.VerticalAlignment = VerticalAlignment.Top;
            jobWorkspace.Children.Add(RustyUi.Pair(list, selected, 750));
            var guidance = new Expander
            {
                Header = "Review, watching and recovery",
                HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Content = Stack(
                    Body("Review compares both sides. Apply once and Apply + watch each require confirmation. No deletions are mirrored."),
                    Body("All jobs start paused. Only local disk jobs can be watched. A conflict or error stops that job."),
                    Body("Replacements move to .rusty-sync-versions on the receiving side. Pause all jobs and recover to a separate folder. Inspect the copy before putting files back, then review again."))
            };
            var page = new ScrollViewer { Content = Stack(watchPanel, noJobs, jobWorkspace, guidance) };
            jobs.SizeTo(page, 205);
            return page;
        }

        private FrameworkElement BuildSetup()
        {
            Grid FolderLine(string label, TextBox field)
            {
                var side = Label(label);
                side.Width = 46;
                var pick = Action("Browse", () => Pick(field));
                AutomationProperties.SetName(field, $"{label} folder");
                AutomationProperties.SetName(pick, $"Browse {label.ToLowerInvariant()} folder");
                return Row(side, field, pick);
            }

            setupTitle.TextWrapping = TextWrapping.Wrap;
            foreach (var input in new[] { name, left, right, rules, interval }) input.TextChanged += (_, _) => MarkEdited();
            mode.SelectionChanged += (_, _) => MarkEdited();
            var swap = Action("Swap sides", () =>
            {
                (left.Text, right.Text) = (right.Text, left.Text);
                return Task.CompletedTask;
            });
            swap.VerticalAlignment = VerticalAlignment.Bottom;
            var folders = Card(Stack(setupTitle, name, FolderLine("Left", left), FolderLine("Right", right),
                RustyUi.Pair(mode, swap, 300, 1.5), RustyUi.Inset(directionHelp),
                Note("Use two existing, separate folders on local or mapped drives. Windows handles share access. No drive roots, UNC addresses or links.")));
            var scope = Card(Stack(Heading("Scope"), interval,
                Note("10–86,400 seconds. Checks on local disks run only after you review and choose Apply + watch, and stop when Sync closes."),
                rules, Note(@"Examples: *.tmp excludes a name anywhere; work\private\** excludes a subtree. Other hidden files are included. Changes to folders, direction or rules begin a new baseline."),
                Action("Reset rules", () => { rules.Text = Text(defaults, "excludes"); return Task.CompletedTask; })));
            folders.VerticalAlignment = scope.VerticalAlignment = VerticalAlignment.Top;
            form.Content = Stack(RustyUi.Pair(folders, scope, 715, 1.12),
                RustyUi.Toolbar(Action("Save & review", () => Save(true), true),
                    Action("Save only", () => Save(false)), Action("Discard edits", Discard)));
            return new ScrollViewer { Content = Stack(draftNotice, form) };
        }

        private FrameworkElement BuildReview()
        {
            AutomationProperties.SetName(search, "Filter relative paths");
            AutomationProperties.SetName(category, "Type of change");
            AutomationProperties.SetName(progress, "Sync task progress");
            phase.TextWrapping = TextWrapping.Wrap;
            working.Visibility = planBody.Visibility = selection.Visibility = recoveryResult.Visibility = Visibility.Collapsed;
            working.Children.Add(progressNote);
            working.Children.Add(progress);
            working.Children.Add(Action("Cancel task", Cancel));
            search.KeyDown += async (_, e) =>
            {
                if (e.Key != VirtualKey.Enter) return;
                e.Handled = true;
                await host.GuardAsync(() => Query());
            };
            previous.Click += async (_, _) => await host.GuardAsync(() => Query(-1));
            next.Click += async (_, _) => await host.GuardAsync(() => Query(1));
            changes.Rows.SelectionChanged += (_, _) => Inspect();
            changes.SizeTo(reviewPage, 385);
            static Grid EvidenceLine(string label, TextBlock first, TextBlock second) =>
                RustyUi.Cells((Note(label), .85), (first, 1.7), (second, 1.7));
            var evidence = Stack(
                EvidenceLine("Side", RustyUi.Cell("Left", true, true), RustyUi.Cell("Right", true, true)),
                EvidenceLine("Size", leftEvidence.Size, rightEvidence.Size),
                EvidenceLine("Modified", leftEvidence.Modified, rightEvidence.Modified),
                EvidenceLine("SHA-256", leftEvidence.Hash, rightEvidence.Hash));
            evidence.Spacing = 5;
            Button CopySide(string label, int side) => Action(label,
                () => Copy(Path.Combine(Folder(plan.GetProperty("job"), side), Text(SelectedRow, "path"))));
            selection.Children.Add(Card(Stack(decision, selectedPath, reason, RustyUi.Inset(evidence),
                RustyUi.Toolbar(CopySide("Copy left path", 0), CopySide("Copy right path", 1)), choices)));

            static StackPanel Total(string title, TextBlock value)
            {
                var label = RustyUi.Cell(title, numeric: true, muted: true);
                AutomationProperties.SetLabeledBy(value, label);
                var field = Stack(label, value);
                field.Spacing = 2;
                return field;
            }
            var copies = RustyUi.Cells((Total("Left → right", toRight), 1), (Total("Right → left", toLeft), 1), (Total("Identical", identical), 1));
            var skipped = RustyUi.Cells((Total("Excluded / blocked", excluded), 1.4),
                (Total("Skipped once", omitted), 1), (Total("Conflicts resolved", resolved), 1.35));
            planBody.Children.Add(RustyUi.Inset(Stack(summary, RustyUi.Pair(copies, skipped, 735, .85))));
            var reset = IconButton("\uE894", "Clear change filters");
            reset.Click += async (_, _) =>
            {
                if (changingPlan) return;
                category.SelectedIndex = 0;
                search.Text = "";
                await host.GuardAsync(() => Query());
            };
            planBody.Children.Add(Row(category, search, RustyUi.Toolbar(Action("Filter", () => Query()), reset)));
            var browser = Stack(RustyUi.Toolbar(previous, next, range), changes.Panel);
            comparison.Children.Add(RustyUi.Pair(browser, selection, 775, 1.04));
            planBody.Children.Add(comparison);
            planBody.Children.Add(noChanges);
            planBody.Children.Add(noMatches);
            watchOption.Content = Action("Apply + watch", () => Apply(true));
            planBody.Children.Add(Body("Filters are for inspection only. Apply includes all pages and hidden rows, except skipped files and unresolved conflicts."));
            planBody.Children.Add(watchHelp);
            planBody.Children.Add(RustyUi.Toolbar(Action("Apply once", () => Apply(false), true), watchOption,
                Action("Compare again", () => StartReview(Number(plan.GetProperty("job"), "id")))));
            reviewPage.Content = Stack(Card(Stack(phase, explanation, working, recoveryResult)), planBody);
            var find = new KeyboardAccelerator { Key = VirtualKey.F, Modifiers = VirtualKeyModifiers.Control };
            find.Invoked += (_, args) => { if (HasPlan) { search.Focus(FocusState.Keyboard); search.SelectAll(); args.Handled = true; } };
            reviewPage.KeyboardAccelerators.Add(find);
            return reviewPage;
        }

        private FrameworkElement BuildHistory()
        {
            AutomationProperties.SetName(activityQuery, "Filter activity by task or detail");
            activityQuery.TextChanged += (_, _) => FilterActivity();
            errorsOnly.Click += (_, _) => FilterActivity();
            eventTitle.TextWrapping = TextWrapping.Wrap;
            events.Rows.SelectionChanged += (_, _) => ShowEvent();
            events.SizeTo(history, 170);
            var inspector = Card(Stack(eventTitle, eventTime, eventDetail));
            inspector.VerticalAlignment = VerticalAlignment.Top;
            activityWorkspace.Children.Add(RustyUi.Pair(events.Panel, inspector, 765, 1.5));
            history.Content = Stack(Row(errorsOnly, activityQuery, Action("Refresh", LoadActivity)),
                activityNote, activityWorkspace, noEvents, noEventsMatch);
            FilterActivity();
            return history;
        }

        internal void Build()
        {
            host.CanClosePreviewAsync = CanClose;
            host.ReceivePathsAsync = ReceiveFolders;
            host.Root.AllowDrop = true;
            host.Root.DragOver += (_, args) =>
            {
                if (!busy && !readingInput && args.DataView.Contains(StandardDataFormats.StorageItems))
                    args.AcceptedOperation = DataPackageOperation.Copy;
            };
            host.Root.Drop += async (_, args) =>
            {
                args.Handled = true;
                if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
                await host.GuardAsync(async () =>
                {
                    var paths = await args.DataView.GetStorageItemsAsync();
                    if (paths.Any(item => item is not StorageFolder))
                        throw new InvalidOperationException("Choose one or two existing local folders, not files.");
                    await ReceiveFolders(paths.Select(item => item.Path).ToArray());
                });
            };
            host.syncTimer.Tick += async (_, _) => await host.GuardAsync(Poll);
            host.AddPage("Jobs", "\uE895", BuildJobs(), LoadJobs, Action("New job", () => Edit(true), true));
            host.AddPage("Set up", "\uE713", BuildSetup(), BeforeSetup, Action("New job", () => Edit(true)));
            host.AddPage("Review", "\uE8A5", BuildReview());
            host.AddPage("Activity", "\uE81C", BuildHistory(), LoadActivity);
        }
    }
}
