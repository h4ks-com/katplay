//! The first screen: the consoles katplay is registered with, and the others
//! on the network.

use katui::proto::input::{InputEvent, Key};
use katui::ui::{Align, Element, Length};
use katui::widgets::{ListState, Theme, button, dialog, hint, label, primary_button, title};

use crate::console::{Console, Kind, Registration, State};
use crate::look;
use crate::settings::Quality;
use crate::shell::{Action, Message};

/// How many consoles the list shows at once.
const VISIBLE: usize = 8;

/// One console in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub name: String,
    pub kind: Kind,
    pub address: String,
    /// What the network says about it; `None` when it is not on the network.
    pub state: Option<State>,
    pub registered: bool,
}

impl Row {
    fn state_text(&self) -> String {
        self.state
            .map_or_else(|| "not found".to_owned(), |state| state.to_string())
    }

    /// The line under the name: the address and what Enter does.
    fn detail(&self) -> String {
        let next = match (self.registered, self.state) {
            (false, _) => "press Enter to register",
            (true, Some(State::Ready)) => "press Enter to play",
            (true, Some(State::Standby)) => "press Enter to wake and play",
            (true, _) => "turn it on to play",
        };
        format!("{}   {next}", self.address)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Library {
    selection: ListState,
    /// Whether the dialog asking to forget the selected console is open.
    forgetting: bool,
}

impl Library {
    pub(crate) fn selected(&self) -> usize {
        self.selection.selected()
    }

    pub(crate) fn resize(&mut self, rows: usize) {
        self.selection.resize(rows, VISIBLE);
    }

    pub(crate) fn forgetting(&self) -> bool {
        self.forgetting
    }

    pub(crate) fn ask_to_forget(&mut self) {
        self.forgetting = true;
    }

    pub(crate) fn cancel_forget(&mut self) {
        self.forgetting = false;
    }

    /// The list, or what to do while it is empty.
    pub(crate) fn view(
        &self,
        rows: &[Row],
        quality: Quality,
        notice: Option<&str>,
    ) -> Element<Message> {
        let theme = Theme::current();
        let body = if rows.is_empty() {
            empty()
        } else {
            let consoles = self.selection.in_view().filter_map(|index| {
                rows.get(index)
                    .map(|row| console(row, index == self.selected()))
            });
            Element::column(consoles)
                .gap(theme.cell_height() * 0.4)
                .width(Length::Fill)
        };
        let notice = notice.map(|notice| label(notice.to_owned()));
        let selected = rows.get(self.selected());
        let hints = hints(selected, quality);
        let hints: Vec<(&str, &str)> = hints
            .iter()
            .map(|(key, action)| (*key, action.as_str()))
            .collect();
        let content = look::column(
            [title("katplay"), body]
                .into_iter()
                .chain(notice)
                .chain([look::keys(&hints)]),
        );
        let forget = self.forgetting.then(|| {
            let name = selected.map_or("this console", |row| row.name.as_str());
            dialog(
                &format!("Forget {name}?"),
                label("To play it again, register it with a new code from the console"),
                [
                    button("Keep it", Message::ask(Action::CancelForget)),
                    primary_button("Forget it", Message::ask(Action::Forget)),
                ],
                Message::ask(Action::CancelForget),
            )
        });
        katui::widgets::page([content].into_iter().chain(forget))
            .align(Align::Center)
            .padding(theme.cell_height() * 2.0)
    }

    /// A key for the list; what it asks for.
    pub(crate) fn input(&mut self, event: &InputEvent, rows: &[Row]) -> Option<Action> {
        let registered = rows.get(self.selected()).is_some_and(|row| row.registered);
        if self.forgetting {
            return match event {
                InputEvent::Key(Key::Escape, _) => Some(Action::CancelForget),
                InputEvent::Key(Key::Enter, _) if registered => Some(Action::Forget),
                _ => None,
            };
        }
        self.selection.handle(event);
        match event {
            InputEvent::Key(Key::Enter, _) if !rows.is_empty() => Some(if registered {
                Action::Pick
            } else {
                Action::Register
            }),
            InputEvent::Key(Key::Char('a'), _) => Some(Action::AddByAddress),
            InputEvent::Key(Key::Char('x'), _) if registered => Some(Action::Forget),
            InputEvent::Key(Key::Char('w'), _) if registered => Some(Action::Wake),
            InputEvent::Key(Key::Tab, _) => Some(Action::NextQuality),
            _ => None,
        }
    }
}

/// One console: a dot in the color of its state, its name, model and state, and below them
/// its address and what Enter does.
fn console(row: &Row, selected: bool) -> Element<Message> {
    let theme = Theme::current();
    let color = look::state_color(row.state);
    let top = Element::row([
        look::dot(color),
        label(row.name.clone()).weight(700),
        Element::spacer(),
        look::small(row.kind.to_string(), theme.muted),
        look::small(row.state_text(), color),
    ])
    .gap(theme.cell_width())
    .align(Align::Center)
    .width(Length::Fill);
    let item = Element::column([top, hint(row.detail())])
        .gap(theme.cell_height() * 0.2)
        .padding_xy(theme.cell_width() * 1.5, theme.cell_height() * 0.5)
        .radius(theme.radius())
        .width(Length::Fill)
        .border(1.0, theme.outline(selected));
    if selected {
        item.background(theme.highlight.clone())
    } else {
        item.background(theme.raised.clone())
    }
}

/// The list while no console has answered yet.
fn empty() -> Element<Message> {
    let theme = Theme::current();
    Element::column([
        label("Turn on your PS5 or PS4 on this computer's network"),
        hint("It shows up here once it answers. Press a to add it by its address instead"),
    ])
    .gap(theme.cell_height() * 0.5)
    .padding_xy(theme.cell_width() * 1.5, theme.cell_height() * 0.8)
    .radius(theme.radius())
    .width(Length::Fill)
    .background(theme.raised.clone())
}

/// The keys that do something for the selected console.
fn hints(selected: Option<&Row>, quality: Quality) -> Vec<(&'static str, String)> {
    let enter = selected.map(|row| {
        if !row.registered {
            "register"
        } else if row.state == Some(State::Standby) {
            "wake and play"
        } else {
            "play"
        }
    });
    let registered = selected.is_some_and(|row| row.registered);
    let resting = selected.is_some_and(|row| row.state == Some(State::Standby));
    enter
        .map(|action| ("Enter", action))
        .into_iter()
        .chain((registered && resting).then_some(("w", "wake")))
        .chain(registered.then_some(("x", "forget")))
        .chain([("a", "add by address")])
        .map(|(key, action)| (key, action.to_owned()))
        .chain([
            ("Tab", format!("change quality ({quality})")),
            ("Ctrl+C", "quit".to_owned()),
        ])
        .collect()
}

/// The rows of the list: the registrations with what the network says about
/// them, then the consoles on the network that have no registration.
pub(crate) fn rows(registrations: &[Registration], discovered: &[Console]) -> Vec<Row> {
    let mut rows: Vec<Row> = registrations
        .iter()
        .map(|registration| Row {
            name: registration.name.clone(),
            kind: registration.kind,
            address: registration.host.clone(),
            state: discovered
                .iter()
                .find(|console| console.address == registration.host)
                .map(|console| console.state),
            registered: true,
        })
        .collect();
    let mut found: Vec<Row> = discovered
        .iter()
        .filter(|console| {
            !registrations
                .iter()
                .any(|registration| registration.host == console.address)
        })
        .map(|console| Row {
            name: console.name.clone(),
            kind: console.kind,
            address: console.address.clone(),
            state: Some(console.state),
            registered: false,
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    rows.append(&mut found);
    rows
}
