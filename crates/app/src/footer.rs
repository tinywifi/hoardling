use crate::keymap::{Keymap, readable};
use crate::{KeyHint, MainWindow, PreviewKind};
use slint::{Model, ModelRc, VecModel};

/// The keys that do something right now, for the footer. Ask again when the rows, the selection,
/// the preview or the search changed.
pub fn hints(window: &MainWindow, keys: &Keymap) -> ModelRc<KeyHint> {
    let rows = window.get_rows().row_count();
    let clip = usize::try_from(window.get_selected()).is_ok_and(|index| index < rows);
    let text = window.get_preview().kind != PreviewKind::Image;
    let clear = if window.get_query().is_empty() {
        "close"
    } else {
        "clear search"
    };
    let commands = [
        ("paste", "paste", clip),
        ("paste-plain", "paste plain", clip && text),
        ("delete", "remove", clip),
        ("clear", clear, true),
    ];
    let shown = commands.into_iter().filter_map(|(id, action, applies)| {
        let chord = keys.chord(id);
        (applies && keys.command(chord) == Some(id)).then(|| KeyHint {
            key: readable(chord).into(),
            action: action.into(),
        })
    });
    ModelRc::new(shown.collect::<VecModel<_>>())
}
