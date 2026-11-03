//! Keyboard and mouse reference.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use super::mail::{draw_status, draw_toolbar_simple};
use super::{Target, Ui};
use crate::app::App;

const SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Navigate",
        &[
            ("Tab / Shift+Tab", "Next / previous pane"),
            ("1  2  3", "Folders / list / message pane"),
            ("j k  ↓ ↑", "Move selection or scroll"),
            ("Space / b", "Page down / up"),
            ("g  G", "Top / bottom"),
            ("Enter", "Open folder or message"),
            ("z", "Full-screen message (Esc to return)"),
        ],
    ),
    (
        "Messages",
        &[
            ("c", "Compose new message"),
            ("r / R / f", "Reply / reply all / forward"),
            ("s  u", "Star / toggle read"),
            ("e  d  m", "Archive / delete / move to folder"),
            ("/", "Search (Tab changes scope, Esc clears)"),
            ("F  o", "Cycle unread-starred filter / sort order"),
            ("v  H", "Toggle plain/HTML text / show headers"),
            ("A", "Attachments: save (Enter) or open (o)"),
            ("y", "Copy message text to the clipboard"),
        ],
    ),
    (
        "Composer",
        &[
            ("Tab / Shift+Tab", "Next / previous field"),
            ("Ctrl+X", "Send (asks for confirmation)"),
            ("Ctrl+S", "Save draft"),
            ("Ctrl+T", "Add or remove attachments"),
            ("Esc", "Close and keep a draft"),
        ],
    ),
    (
        "General",
        &[
            ("Ctrl+R / F5", "Sync now"),
            ("a  ,  D", "Accounts / settings / saved drafts"),
            ("? / F1", "This help"),
            ("q / Ctrl+C", "Quit"),
        ],
    ),
    (
        "Mouse",
        &[
            ("Click", "Select folder, message or button"),
            ("Double-click message", "Full-screen reading"),
            ("Scroll wheel", "Scroll the pane under the pointer"),
            ("Drag pane borders", "Resize folders / list"),
        ],
    ),
];

pub fn draw(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
    let [toolbar, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_toolbar_simple(
        frame,
        ui,
        toolbar,
        &[("Esc", "Close help", Target::AccountsClose)],
    );
    draw_status(frame, app, ui, status);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(ui.theme.border(true))
        .style(ui.theme.panel())
        .title(Line::from(Span::styled(
            " Keyboard & mouse ",
            ui.theme.accent_bold(),
        )));
    let inner = block.inner(body);
    frame.render_widget(block, body);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for (title, entries) in SECTIONS {
        lines.push(Line::from(Span::styled(
            format!(" {title}"),
            ui.theme.accent_bold(),
        )));
        for (keys, description) in *entries {
            lines.push(Line::from(vec![
                Span::styled(format!("   {keys:<22}"), ui.theme.text()),
                Span::styled((*description).to_string(), ui.theme.muted()),
            ]));
        }
        lines.push(Line::raw(""));
    }
    lines.push(Line::from(Span::styled(
        format!(
            " Symbols: {} unread  {} starred  {} answered  + attachment",
            ui.theme.sym_unread(),
            ui.theme.sym_star(),
            ui.theme.sym_answered()
        ),
        ui.theme.muted(),
    )));
    frame.render_widget(Paragraph::new(lines).style(ui.theme.panel()), inner);
}
