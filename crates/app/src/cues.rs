use crate::keymap::{Keymap, readable};
use crate::{ClipRow, KeyHint, MainWindow, PreviewKind};
use slint::{Model, ModelRc, VecModel};

/// The keys that do something for the selected clips, the most important first. Ask again when the
/// rows, the selection or the search changed.
pub fn hints(window: &MainWindow, keys: &Keymap) -> ModelRc<KeyHint> {
    let current = usize::try_from(window.get_selected()).ok();
    let rows = window.get_rows();
    let picked: Vec<ClipRow> = rows
        .iter()
        .enumerate()
        .filter(|(at, row)| row.marked || current == Some(*at))
        .map(|(_, row)| row)
        .collect();
    let all = |test: fn(&ClipRow) -> bool| !picked.is_empty() && picked.iter().all(test);

    let text = all(|row| {
        use PreviewKind::{Code, Colour, Prose};
        matches!(row.kind, Prose | Code | Colour)
    });
    let files = all(|row| row.kind == PreviewKind::Files);
    let kept = all(|row| row.pinned);
    let plain = if files { "paste paths" } else { "paste plain" };
    let keep = if kept { "stop keeping" } else { "keep" };
    let clear = if window.get_query().is_empty() {
        "close"
    } else {
        "clear search"
    };
    let commands = [
        ("paste", "paste", !picked.is_empty()),
        ("paste-plain", plain, text || files),
        ("keep", keep, kept || all(|row| !row.pinned)),
        ("delete", "remove", !picked.is_empty()),
        ("clear", clear, true),
    ];
    let shown = commands.into_iter().filter_map(|(id, action, applies)| {
        let chord = keys.chord(id);
        (applies && keys.command(chord) == Some(id)).then(|| KeyHint {
            key: readable(chord).into(),
            action: match picked.len() {
                2.. if id != "clear" => format!("{action} {}", picked.len()).into(),
                _ => action.into(),
            },
        })
    });
    ModelRc::new(shown.collect::<VecModel<_>>())
}
