// What the screen of the scripts shows. The page and `tests/scripts_screen.rs` both bring it in, each with
// the window it has.

type Stamp = Option<(u64, SystemTime)>;

/// A script, with its file as it was when it was read.
struct Found {
    listed: Listed,
    file: Stamp,
}

/// Reads the files, so it is not for the thread of the window.
fn find(scripts: &mut Scripts, switches: Switches<'_>) -> Result<Vec<Found>, Said> {
    let stamp = |path: &Path| {
        let file = std::fs::metadata(path).ok()?;
        Some((file.len(), file.modified().ok()?))
    };
    let listed = scripts.list(switches)?.into_iter();
    Ok(listed
        .map(|listed| Found {
            file: stamp(&listed.path),
            listed,
        })
        .collect())
}

/// What a script would change in the text, for `Desk::answered`. A long text takes a while.
fn compare_texts(given: &ScriptClip, ran: &Ran) -> Option<Comparison> {
    let Outcome::Keep(changed) = &ran.outcome else {
        return None;
    };
    let text = |clip: &ScriptClip| clip.text.clone().unwrap_or_default();
    let (old, new) = (text(given), text(changed));
    (old != new).then(|| comparison(Some(&old), Some(&new)))
}

/// The clip that a script runs on when it is asked to.
#[derive(Clone)]
struct Given {
    id: ClipId,
    clip: ScriptClip,
    /// It has other formats than its text.
    formatted: bool,
    picture: bool,
    /// It holds copied files.
    files: bool,
    /// The line of the list for a clip without text, such as "Image 640x480". With `text_hidden` for
    /// every clip.
    preview: Option<String>,
    text_hidden: bool,
}

#[derive(Clone)]
struct Ended {
    /// The key of the word on the row, empty if only `said` counts.
    result: &'static str,
    said: Option<Report>,
    file: Stamp,
}

/// A script and what it was given.
struct Run {
    name: String,
    given: Given,
}

struct Pending {
    run: Run,
    /// `None` drops the clip.
    becomes: Option<ScriptClip>,
}

/// The longest title or group that the question shows.
const SHOWN: usize = 4000;

/// The letters of a script in one row. A longer line goes on in the next row, so nothing is left out.
const ROW: usize = 500;

/// The text of a new script, for `Changes`.
fn script_rows(text: &str) -> Vec<ChangeRow> {
    let mut rows = Vec::new();
    // To the engine a comment ends at either of the two signs.
    let text = text.replace("\r\n", "\n");
    let lines = text.strip_suffix('\n').unwrap_or(&text).split(['\n', '\r']);
    for (at, line) in lines.enumerate() {
        let letters: Vec<char> = line.chars().collect();
        for (part, letters) in letters.chunks(ROW).enumerate() {
            let text: String = letters.iter().collect();
            rows.push(script_row(if part == 0 { at + 1 } else { 0 }, &text));
        }
        if letters.is_empty() {
            rows.push(script_row(at + 1, ""));
        }
    }
    rows
}

fn script_row(number: usize, text: &str) -> ChangeRow {
    ChangeRow {
        kind: ChangeKind::Same,
        right: ChangeLine {
            number: match number {
                0 => SharedString::new(),
                number => number.to_string().into(),
            },
            text: styled_as(&[(text, false)], (false, false), true),
            rtl: false,
        },
        change: -1,
        spoken: text.into(),
        ..ChangeRow::default()
    }
}

/// The script that the example button writes.
const EXAMPLE: &str = r#"// use: demand
// Leaves out the spaces and empty lines at the end.
if clip.text != () && clip.text.bytes <= 65536 {
    clip.text = replace(clip.text, "\\s+$", "");
}
"#;

/// In the data folder. One that was saved a moment ago is not written over.
fn add_example(folder: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::File::create_new(folder.join("trim.rhai")))
        .and_then(|mut file| file.write_all(EXAMPLE.as_bytes()))
}

fn help(label: String, description: String) -> Help {
    Help {
        label: label.into(),
        description: description.into(),
        cost: "".into(),
    }
}

fn words(lang: &Lang) -> ScriptWords {
    let say = |key: &str| SharedString::from(lang.say(key, &[]));
    ScriptWords {
        list: say("scripts.list"),
        empty: say("scripts.empty"),
        off: say("scripts.off"),
        run: say("scripts.run"),
        edit: say("scripts.edit"),
        now: say("scripts.now"),
        after: say("scripts.after"),
        change: say("scripts.change"),
        switched_off: say("scripts.switched-off"),
        look: say("scripts.look"),
    }
}

/// The question goes, and with it everything out of the clip that it showed.
fn close_question(list: &ScriptList) {
    list.set_preview("".into());
    list.set_asked("".into());
    list.set_changes(ModelRc::default());
    list.set_lost(ModelRc::default());
    list.set_says(ModelRc::default());
    list.set_line_changes(ModelRc::default());
    list.set_lines(ModelRc::default());
}

/// A line that differs is not shown from its start or to its end.
fn cut_short(rows: &Rows) -> bool {
    (0..rows.len()).any(|at| {
        matches!(
            rows.row(at, None),
            Some(Row::Line { change, cut_start, cut_end, .. })
                if change != Change::Same && (cut_start || cut_end)
        )
    })
}

struct Desk {
    lang: Arc<Lang>,
    /// What the settings allow. The names of the scripts that are off are in `off`.
    switches: Switches<'static>,
    off: Vec<String>,
    given: Option<Given>,
    found: Vec<Found>,
    /// How the last run of a script ended.
    last: HashMap<String, Ended>,
    /// The scripts have a run that they have not answered.
    running: Option<Run>,
    /// A run that waits for a yes.
    pending: Option<Pending>,
    /// A script that is shown for a yes.
    asked: Option<(String, Question)>,
}

impl Desk {
    fn new(lang: Arc<Lang>, switches: Switches<'static>, off: Vec<String>) -> Desk {
        Desk {
            lang,
            switches,
            off,
            given: None,
            found: Vec::new(),
            last: HashMap::new(),
            running: None,
            pending: None,
            asked: None,
        }
    }

    fn say(&self, key: &str) -> String {
        self.lang.say(key, &[])
    }

    fn help_of(&self, key: &str) -> Help {
        let text = format!("scripts.{key}-text");
        help(self.say(&format!("scripts.{key}")), self.say(&text))
    }

    /// What stays the same while the screen is open.
    fn set_words(&self, list: &ScriptList) {
        list.set_words(words(&self.lang));
        list.set_folder_help(self.help_of("folder"));
        list.set_example_help(self.help_of("example"));
        list.set_lines_help(help(self.say("scripts.what-text"), String::new()));
        if let Some(entry) = entry("scripts") {
            let (label, text) = (self.lang.label(entry), self.lang.text(entry));
            list.set_switch_help(help(label.into(), text.into()));
        }
    }

    fn path(&self, name: &str) -> Option<PathBuf> {
        let mut all = self.found.iter().map(|found| &found.listed);
        all.find(|listed| listed.name == name)
            .map(|listed| listed.path.clone())
    }

    fn row(&self, found: &Found) -> ScriptRow {
        let listed = &found.listed;
        let programs = self.switches.outside_programs && !self.switches.elevated;
        let (used, runs) = match listed.used {
            Some(Use::Copy) => ("copy", "copy"),
            Some(Use::Paste) => ("paste", "paste"),
            Some(Use::Demand) if programs => ("demand", "demand-programs"),
            Some(Use::Demand) => ("demand", "demand"),
            None => ("unknown", "unknown"),
        };
        let problem = listed
            .problem
            .as_ref()
            .map(|fault| fault.sentence(&self.lang));
        let on = !self.off.contains(&listed.name);
        let ended = self.last.get(&listed.name);
        let said = ended.and_then(|e| e.said.as_ref());
        let said = said.map_or_else(String::new, |report| report.sentence(&self.lang));
        let failed = ended.is_some_and(|e| e.result == "failed");
        let mut result = ended.map(|e| e.result).unwrap_or_default();
        if self.running.as_ref().is_some_and(|r| r.name == listed.name) {
            result = "running";
        }
        let result = match result {
            "" => String::new(),
            key => self.say(&format!("scripts.result.{key}")),
        };
        let waits = on && listed.question.is_some();
        let cannot_run = problem.is_some().then(|| match waits {
            true => self.say("scripts.waits"),
            false => self.say("scripts.cannot-run"),
        });
        ScriptRow {
            help: help(
                listed.name.clone(),
                self.say(&format!("scripts.runs.{runs}")),
            ),
            used: self.say(&format!("scripts.use.{used}")).into(),
            state: cannot_run.clone().unwrap_or_default().into(),
            result: result.into(),
            wrong: cannot_run.is_some() && !waits || failed,
            on,
            waits,
            can_run: self.switches.scripts
                && self.given.is_some()
                && on
                && problem.is_none()
                && listed.used == Some(Use::Demand),
            problem: problem.unwrap_or(said).into(),
        }
    }

    fn clip_name(&self, given: &Given) -> String {
        let text = given.clip.text.as_ref().filter(|_| !given.text_hidden);
        [given.clip.title.as_ref(), text]
            .into_iter()
            .flatten()
            .filter_map(|text| text.lines().find(|line| !line.trim().is_empty()))
            .map(|line| line.chars().take(40).collect::<String>())
            .next()
            .or_else(|| given.preview.clone())
            .unwrap_or_else(|| self.say("scripts.without-text"))
    }

    /// The line that names the selected clip.
    fn selected_clip(&self) -> String {
        let Some(given) = &self.given else {
            return self.say("scripts.no-clip");
        };
        let name = self.clip_name(given);
        self.lang.say("scripts.selected", &[("name", &name)])
    }

    /// What the settings and the process allow, in words.
    fn notice(&self) -> String {
        if !self.switches.scripts {
            String::new()
        } else if self.switches.elevated {
            self.say("scripts.elevated")
        } else if !self.switches.outside_programs {
            self.say("scripts.no-programs")
        } else {
            String::new()
        }
    }

    /// Changes the rows in place, so that the focus stays. The marked script keeps the mark.
    fn show(&mut self, list: &ScriptList, model: &VecModel<ScriptRow>) {
        // An edited file is another script, so what the last run ended in says nothing of it.
        for found in &self.found {
            let name = &found.listed.name;
            if self.last.get(name).is_some_and(|e| e.file != found.file) {
                self.last.remove(name);
            }
        }
        let marked = model.row_data(list.get_current() as usize);
        list.set_off(!self.switches.scripts);
        list.set_notice(self.notice().into());
        list.set_notice_opens(self.switches.scripts && !self.switches.elevated);
        list.set_selected(self.selected_clip().into());
        let rows: Vec<ScriptRow> = self.found.iter().map(|found| self.row(found)).collect();
        let is_marked = |row: &ScriptRow| {
            marked
                .as_ref()
                .is_some_and(|m| m.help.label == row.help.label)
        };
        let current = rows.iter().position(is_marked).unwrap_or_default();
        model.set_vec(rows);
        list.set_current(current as i32);
    }

    /// `show` with the files as they are now. The line under the list is left with why the folder could
    /// not be read, or empty.
    fn refill(
        &mut self,
        list: &ScriptList,
        model: &VecModel<ScriptRow>,
        found: Result<Vec<Found>, Said>,
    ) {
        let message = match found {
            Ok(found) => {
                self.found = found;
                String::new()
            }
            Err(why) => why.sentence(&self.lang),
        };
        self.show(list, model);
        list.set_message(message.into());
    }

    fn shown(&self, text: Option<&str>) -> String {
        let text = text.unwrap_or_default();
        if text.is_empty() {
            return self.say("scripts.nothing");
        }
        match text.char_indices().nth(SHOWN) {
            Some((end, _)) => format!("{}\u{2026}", &text[..end]),
            None => text.into(),
        }
    }

    /// What is said of two texts that have too many lines to compare.
    fn too_many(&self, old: &str, new: &str) -> String {
        let (from, to) = (old.lines().count() as u64, new.lines().count() as u64);
        if old.is_empty() {
            self.lang.count("scripts.text-new-long", to, &[])
        } else if new.is_empty() {
            self.say("scripts.text-removed")
        } else if from == to {
            self.lang.count("scripts.too-many-same", to, &[])
        } else if from == 1 {
            self.lang.count("scripts.too-many-from-one", to, &[])
        } else {
            let from = self.lang.number(from);
            self.lang
                .count("scripts.too-many-lines", to, &[("from", &from)])
        }
    }

    /// Whether the script is to run on the clip now. One at a time. `answered` follows.
    fn begin(&mut self, list: &ScriptList, model: &VecModel<ScriptRow>, name: &str) -> bool {
        let Some(given) = self.given.clone().filter(|_| self.running.is_none()) else {
            return false;
        };
        self.last.remove(name);
        self.running = Some(Run {
            name: name.into(),
            given,
        });
        list.set_message("".into());
        self.show(list, model);
        true
    }

    /// The screen was left, so neither an open question nor a run that has not answered is kept.
    fn leave(&mut self, list: &ScriptList) {
        self.running = None;
        self.pending = None;
        self.asked = None;
        close_question(list);
    }

    /// Shows a script that is new or has changed, and asks whether it may run. Not while another one
    /// runs, whose answer can ask too.
    fn look(&mut self, list: &ScriptList, name: &str) {
        let mut all = self.found.iter().map(|found| &found.listed);
        let listed = all.find(|listed| listed.name == name);
        let question = listed.and_then(|listed| listed.question.clone());
        let Some(question) = question.filter(|_| self.running.is_none()) else {
            return;
        };
        let runs = match listed.and_then(|listed| listed.used) {
            Some(Use::Copy) => "copy",
            Some(Use::Paste) => "paste",
            Some(Use::Demand) | None => "demand",
        };
        let programs = match question.calls_run {
            false => "calls-no-run",
            true if self.switches.outside_programs && !self.switches.elevated => "calls-run",
            true => "calls-run-off",
        };
        list.set_unseen(true);
        list.set_drops(false);
        list.set_asked(self.say(&format!("scripts.runs.{runs}")).into());
        let says = [self.say(&format!("scripts.{programs}")).into()];
        list.set_says(ModelRc::new(VecModel::from_slice(&says)));
        list.set_apply_help(self.help_of("allow"));
        list.set_discard_help(self.help_of("refuse"));
        list.set_code(true);
        list.set_lines(ModelRc::new(VecModel::from(script_rows(&question.text))));
        let heading = self.lang.say("scripts.let-it-run", &[("name", name)]);
        list.set_preview(heading.into());
        self.asked = Some((name.into(), question));
    }

    /// The script that was shown, if the open question is about one.
    fn take_asked(&mut self, list: &ScriptList) -> Option<(String, Question)> {
        let asked = self.asked.take()?;
        close_question(list);
        Some(asked)
    }

    /// What came of the run. Asks before anything changes.
    fn answered(
        &mut self,
        list: &ScriptList,
        model: &VecModel<ScriptRow>,
        ran: Ran,
        compared: Option<Comparison>,
        found: Result<Vec<Found>, Said>,
    ) {
        let Some(run) = self.running.take() else {
            return;
        };
        let name = run.name.clone();
        let named = |key: &str| self.lang.say(key, &[("name", &name)]);
        let asked = self.clip_name(&run.given);
        let asked = self.lang.say("scripts.asked", &[("name", &asked)]);
        let mut changes = Vec::new();
        let mut lines = None;
        let mut lost = Vec::new();
        let mut says = Vec::new();
        let mut heading = String::new();
        let mut apply = "apply";
        let mut drops = false;
        let mut unseen = false;
        // An error stands on the row, so the line under the list does not say it again.
        let mut message = String::new();
        let mut ended = None;
        let mut pending = None;
        if ran.failed || ran.error.is_some() {
            ended = Some("failed");
        } else {
            match ran.outcome {
                Outcome::Skip => {
                    drops = true;
                    apply = "apply-drop";
                    heading = named("scripts.would-drop");
                    pending = Some(Pending { run, becomes: None });
                }
                Outcome::Keep(mut changed) => {
                    let given = &run.given;
                    let text = |clip: &ScriptClip| clip.text.clone().unwrap_or_default();
                    let (old, new) = (text(&given.clip), text(&changed));
                    // No text and an empty one look the same here, and a picture must not become the
                    // second for it.
                    if old == new {
                        changed.text = given.clip.text.clone();
                    }
                    let plain = |v: &Option<String>| v.as_deref().unwrap_or_default().to_owned();
                    for (what, before, after) in [
                        ("scripts.what-title", &given.clip.title, &changed.title),
                        ("scripts.what-group", &given.clip.group, &changed.group),
                    ] {
                        if plain(before) == plain(after) {
                            continue;
                        }
                        let what = self.say(what);
                        if plain(before).trim() == plain(after).trim() {
                            says.push(self.lang.say("scripts.blanks", &[("what", &what)]));
                        }
                        changes.push(ScriptChange {
                            what: what.into(),
                            before: self.shown(before.as_deref()).into(),
                            after: self.shown(after.as_deref()).into(),
                        });
                    }
                    if old != new {
                        if given.picture {
                            unseen = true;
                            lost.push(self.say("scripts.picture-removed"));
                        }
                        // What is in a clip without text goes too, and that is not its formatting.
                        let gone = given.files
                            || given.formatted && given.clip.text.is_none() && !given.picture;
                        if gone {
                            unseen = true;
                            lost.push(self.say("scripts.files-removed"));
                        }
                        if new.is_empty() {
                            unseen = true;
                            lost.push(self.say("scripts.nothing-left"));
                        } else if given.formatted && !given.picture && !gone {
                            lost.push(self.say("scripts.formatting-lost"));
                        }
                        match compared {
                            Some(Comparison::Rows(rows)) => {
                                if old.is_empty() {
                                    says.push(self.say("scripts.text-new"));
                                } else if new.is_empty() {
                                    says.push(self.say("scripts.text-removed"));
                                }
                                if cut_short(&rows) {
                                    says.push(self.say("scripts.long-line"));
                                }
                                let rows = ChangeRows::new(rows, self.lang.clone());
                                says.extend(rows.note());
                                lines = Some(rows);
                            }
                            // The texts differ, so no line shows it: the answer must not look safe.
                            Some(Comparison::NoRows(why)) => {
                                unseen = true;
                                says.push(match why {
                                    NoRows::SameLines => self.say("scripts.line-endings"),
                                    NoRows::TooManyLines => self.too_many(&old, &new),
                                    why => why.sentence(&self.lang),
                                });
                            }
                            None => unseen = true,
                        }
                    }
                    for (what, before, after) in [
                        ("scripts.title-removed", &given.clip.title, &changed.title),
                        ("scripts.group-removed", &given.clip.group, &changed.group),
                    ] {
                        if !plain(before).is_empty() && plain(after).is_empty() {
                            lost.push(self.say(what));
                        }
                    }
                    if old == new && changes.is_empty() {
                        message = named("scripts.no-change");
                        ended = Some("unchanged");
                    } else {
                        heading = named("scripts.would-change");
                        pending = Some(Pending {
                            run,
                            becomes: Some(changed),
                        });
                    }
                }
            }
        }
        self.pending = pending;
        match ended {
            Some(result) => self.ended(list, model, &name, result, ran.error.clone(), found),
            None => self.refill(list, model, found),
        }
        // A script whose file is gone has no row that could say what happened.
        if let Some(report) = &ran.error
            && !model.iter().any(|row| row.help.label == name.as_str())
        {
            message = report.sentence(&self.lang);
        }
        if !message.is_empty() {
            list.set_message(message.into());
        }
        list.set_unseen(unseen);
        list.set_asked(asked.into());
        let texts = |all: Vec<String>| {
            let all: Vec<SharedString> = all.into_iter().map(Into::into).collect();
            ModelRc::new(VecModel::from(all))
        };
        list.set_lost(texts(lost));
        list.set_drops(drops);
        list.set_apply_help(self.help_of(apply));
        list.set_discard_help(self.help_of("discard"));
        list.set_code(false);
        list.set_changes(ModelRc::new(VecModel::from(changes)));
        list.set_says(texts(says));
        let firsts = lines.as_ref().map(|rows| rows.firsts().to_vec());
        list.set_line_changes(ModelRc::new(VecModel::from(firsts.unwrap_or_default())));
        list.set_lines(lines.map_or_else(ModelRc::default, ModelRc::new));
        list.set_preview(heading.into());
    }

    /// The question is answered. The caller does what was asked, and `ended` follows.
    fn take_question(&mut self, list: &ScriptList) -> Option<Pending> {
        close_question(list);
        self.pending.take()
    }

    /// Puts on the row how a run of the script ended.
    fn ended(
        &mut self,
        list: &ScriptList,
        model: &VecModel<ScriptRow>,
        name: &str,
        result: &'static str,
        said: Option<Report>,
        found: Result<Vec<Found>, Said>,
    ) {
        let now = found.as_ref().unwrap_or(&self.found).iter();
        let file = now
            .filter(|found| found.listed.name == name)
            .find_map(|found| found.file);
        self.last.insert(name.into(), Ended { result, said, file });
        self.refill(list, model, found);
    }
}
