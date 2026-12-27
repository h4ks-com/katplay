//! Registering a console: the link code the console shows, the PSN account
//! to register, and the registration itself.

use std::sync::Arc;

use katui::proto::input::{InputEvent, Key};
use katui::ui::{Align, Element};
use katui::widgets::{
    Edit, Focus, TextField, Theme, button, hint, label, primary_button, tabs, text_field, title,
};

use crate::Error;
use crate::chiaki::registration::Registration;
use crate::chiaki::registration::Request;
use crate::console::Kind;
use crate::look;
use crate::psn;
use crate::shell::{Action, Message};

/// The text fields of the form, in the order Tab walks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Address,
    Code,
    Account,
}

/// How the account is found: by the link PSN ends a sign-in on, or by a
/// public online id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    Link,
    Name,
}

/// What there is to look the account up with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Account {
    /// The link the browser ended on after signing in to PSN.
    Link(String),
    /// A public online id.
    Name(String),
}

pub(crate) struct Register {
    address: TextField,
    /// The console's name, when discovery found it; its address is then known.
    name: Option<String>,
    code: TextField,
    account: TextField,
    by: By,
    focus: Focus<Field>,
    /// The account id, once PSN or the lookup gave it.
    found: Option<[u8; 8]>,
    /// Whether the account is being looked up so the registration starts right after.
    chained: bool,
    /// The account text of the lookup under way, so an answer for older text is dropped.
    asked: Option<String>,
    /// What is under way, or what went wrong.
    status: Option<Status>,
    /// The registration asked for, and the one under way (dropping it cancels it).
    pending: Option<Request>,
    under_way: Option<Registration>,
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Busy(String),
    Problem(String),
}

impl Register {
    /// The form for `console`, the name, address and model discovery found, or for a console
    /// of `kind` whose address the reader types.
    pub(crate) fn new(console: Option<(String, String)>, kind: Kind) -> Self {
        let (name, address) = console.unzip();
        let focus = if address.is_some() {
            Focus::new(Field::Code, [Field::Account])
        } else {
            Focus::new(Field::Address, [Field::Code, Field::Account])
        };
        Self {
            address: TextField::with_text(address.unwrap_or_default()),
            name,
            code: TextField::default(),
            account: TextField::default(),
            by: By::Name,
            focus,
            found: None,
            chained: false,
            asked: None,
            status: None,
            pending: None,
            under_way: None,
            kind,
        }
    }

    pub(crate) fn view(&self) -> Element<Message> {
        let theme = Theme::current();
        let focused = |field| self.focus.is(field);
        let heading = self.name.as_ref().map_or_else(
            || "Add a console".to_owned(),
            |name| format!("Register {name}"),
        );
        let console: Vec<Element<Message>> = match &self.name {
            Some(_) => vec![hint(format!("{} at {}", self.kind, self.address.text()))],
            None => vec![
                step(
                    1,
                    "Type the console's address, as it shows in the console's network settings",
                ),
                text_field(&self.address, "like 192.168.1.20", focused(Field::Address)),
            ],
        };
        let first = u8::from(self.name.is_none());
        let link_device = match self.kind {
            Kind::PS5 => "On the console, open Settings, System, Remote Play, Link Device",
            Kind::PS4 => {
                "On the console, open Settings, Remote Play Connection Settings, Add Device"
            }
        };
        let account: Vec<Element<Message>> = match self.by {
            By::Name => vec![text_field(
                &self.account,
                "your online id",
                focused(Field::Account),
            )],
            By::Link => vec![
                Element::row([
                    button("Open the sign-in page", Message::ask(Action::OpenSignIn)),
                    hint("then paste the address the browser ends on"),
                ])
                .gap(theme.cell_width())
                .align(Align::Center),
                text_field(
                    &self.account,
                    &format!("{}?code=...", psn::REDIRECT),
                    focused(Field::Account),
                ),
            ],
        };
        let status = self.status.as_ref().map(|status| match status {
            Status::Busy(text) => label(text.clone()),
            Status::Problem(text) => look::problem(text.clone()),
        });
        let actions = Element::row([
            primary_button("Register", Message::ask(Action::Link)),
            button("Cancel", Message::ask(Action::Back)),
        ])
        .gap(theme.cell_width());
        let content = look::column(
            [title(heading)]
                .into_iter()
                .chain(console)
                .chain([
                    step(first + 1, link_device),
                    step(first + 2, "Type the 8-digit code it shows"),
                    text_field(&self.code, "8 digits", focused(Field::Code)),
                    step(first + 3, "Choose the PSN account to play with"),
                    tabs(
                        &["Online id", "Sign in to PSN"],
                        usize::from(self.by == By::Link),
                        |index| {
                            Message::ask(Action::Source(if index == 1 {
                                By::Link
                            } else {
                                By::Name
                            }))
                        },
                    ),
                ])
                .chain(account)
                .chain(status)
                .chain([
                    actions,
                    look::keys(&[
                        ("Tab", "next field"),
                        ("Enter", "continue"),
                        ("Esc", "cancel"),
                    ]),
                ]),
        );
        look::screen(content)
    }

    /// A key for the form; what it asks for.
    pub(crate) fn input(&mut self, event: &InputEvent) -> Option<Action> {
        if self.under_way.is_some() {
            // Dropping the registration cancels it, so a console that never answers
            // cannot hold the form.
            if let InputEvent::Key(Key::Escape, _) = event {
                self.under_way = None;
                self.pending = None;
                return Some(Action::Back);
            }
            return None;
        }
        if self.focus.handle(event) {
            return None;
        }
        if let InputEvent::Key(Key::Escape, _) = event {
            return Some(Action::Back);
        }
        let field = self.focus.current();
        let edit = match field {
            Field::Address => self.address.handle(event),
            Field::Code => self.code.handle(event),
            Field::Account => self.account.handle(event),
        };
        match (edit, field) {
            (Edit::Submitted, Field::Address) => Some(Action::Focus(Field::Code)),
            (Edit::Submitted, Field::Code) => Some(Action::Focus(Field::Account)),
            (Edit::Submitted, Field::Account) => Some(Action::Link),
            (Edit::Changed, _) => {
                if field == Field::Account {
                    self.forget_account();
                }
                self.status = None;
                None
            }
            (Edit::Moved | Edit::Ignored, _) => None,
        }
    }

    pub(crate) fn focus(&mut self, field: Field) {
        self.focus.set(field);
    }

    /// The address typed for the console, when it looks like one.
    fn address(&self) -> Option<String> {
        let address = self.address.text().trim();
        (!address.is_empty() && !address.chars().any(char::is_whitespace))
            .then(|| address.to_owned())
    }

    /// Find the account the way `by` names.
    pub(crate) fn look_by(&mut self, by: By) {
        self.by = by;
        self.forget_account();
        self.status = None;
    }

    /// Drop the account found and any lookup under way, for an account typed anew.
    fn forget_account(&mut self) {
        self.found = None;
        self.asked = None;
        self.chained = false;
    }

    /// What to look the account up with; a status is shown instead when there is nothing.
    pub(crate) fn lookup(&mut self) -> Option<Account> {
        let text = self.account.text().trim().to_owned();
        if text.is_empty() {
            self.status = Some(Status::Problem(match self.by {
                By::Name => "Type your online id".to_owned(),
                By::Link => "Paste the address the browser ended on".to_owned(),
            }));
            return None;
        }
        self.asked = Some(text.clone());
        Some(if self.by == By::Link {
            Account::Link(text)
        } else {
            Account::Name(text)
        })
    }

    /// PSN answered the lookup; an answer for text changed since is dropped.
    pub(crate) fn found(&mut self, account: Result<[u8; 8], Arc<Error>>) {
        if self.asked.take().as_deref() != Some(self.account.text().trim()) {
            return;
        }
        let found = match account {
            Ok(found) => Some(found),
            Err(error) => {
                self.chained = false;
                self.status = Some(Status::Problem(error.to_string()));
                None
            }
        };
        self.found = found;
    }

    /// Whether the account was looked up for a registration that starts now.
    pub(crate) fn take_register_after_lookup(&mut self) -> bool {
        std::mem::take(&mut self.chained) && self.found.is_some()
    }

    /// Look the account up first, then register; whether there is an account to look up.
    pub(crate) fn register_after_lookup(&mut self) -> Option<Account> {
        let account = self.lookup()?;
        self.chained = true;
        self.status = Some(Status::Busy("Looking up the account...".to_owned()));
        Some(account)
    }

    pub(crate) fn has_account(&self) -> bool {
        self.found.is_some()
    }

    /// The registration to start; a status is shown instead when the form is
    /// not ready for one.
    pub(crate) fn request(&mut self) -> Option<Request> {
        let pin = eight_digits(self.code.text());
        let account = self.found;
        self.status = match (self.address(), pin, account) {
            (None, _, _) => Some(Status::Problem("Type the console's address".to_owned())),
            (_, None, _) => Some(Status::Problem(
                "Type the 8-digit code the console shows".to_owned(),
            )),
            (_, _, None) => Some(Status::Problem("Choose the PSN account first".to_owned())),
            (Some(host), Some(pin), Some(psn_account_id)) => {
                self.status = Some(Status::Busy(
                    "Registering, keep the code on the console's screen...".to_owned(),
                ));
                self.pending = Some(Request {
                    host,
                    ps5: self.kind == Kind::PS5,
                    psn_account_id,
                    pin,
                });
                return self.pending.clone();
            }
        };
        self.pending = None;
        None
    }

    /// The registration under way, kept so it runs until it reports.
    pub(crate) fn hold(&mut self, registration: Registration) {
        self.under_way = Some(registration);
    }

    pub(crate) fn failed(&mut self, error: impl std::fmt::Display) {
        self.under_way = None;
        self.status = Some(Status::Problem(error.to_string()));
    }

    /// The registration asked for, once the form was ready for one.
    pub(crate) fn pending(&self) -> Option<&Request> {
        self.pending.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn status(&self) -> Option<&str> {
        self.status
            .as_ref()
            .map(|(Status::Busy(text) | Status::Problem(text))| text.as_str())
    }
}

/// One numbered step of the form.
fn step(number: u8, text: &str) -> Element<Message> {
    let theme = Theme::current();
    Element::row([
        Element::column([label(number.to_string()).weight(800).color(theme.on_accent)])
            .align(Align::Center)
            .size(theme.columns(2.5), theme.rows(1.1))
            .radius(theme.radius())
            .background(katui::draw::Paint::Solid(theme.accent)),
        label(text.to_owned()),
    ])
    .gap(theme.cell_width())
    .align(Align::Center)
}

/// The eight digits of a link code.
pub(crate) fn eight_digits(text: &str) -> Option<u32> {
    let text = text.trim();
    (text.len() == 8 && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use katui::proto::input::{InputEvent, Key, Mods};

    use super::Register;
    use crate::Error;
    use crate::chiaki::registration::Request;
    use crate::console::Kind;
    use crate::shell::Action;

    const ENTER: InputEvent = InputEvent::Key(Key::Enter, Mods::NONE);

    fn type_into(form: &mut Register, text: &str) {
        for letter in text.chars() {
            form.input(&InputEvent::Key(Key::Char(letter), Mods::NONE));
        }
    }

    /// Type `text` as the account, look it up and give the form PSN's `result`.
    fn answer(form: &mut Register, text: &str, result: Result<[u8; 8], Arc<Error>>) {
        form.focus(super::Field::Account);
        type_into(form, text);
        form.lookup();
        form.found(result);
    }

    fn found(address: &str) -> (String, String) {
        ("PS5-123".to_owned(), address.to_owned())
    }

    #[test]
    fn a_form_needs_an_address_eight_digits_and_an_account() {
        let mut form = Register::new(Some(found("192.0.2.10")), Kind::PS5);
        assert_eq!(form.request(), None);
        assert!(
            form.status()
                .is_some_and(|status| status.contains("8-digit code"))
        );
        assert!(
            form.focus.is(super::Field::Code),
            "a console discovery found starts on its code"
        );
        type_into(&mut form, "1234567");
        assert_eq!(form.request(), None, "seven digits are not a link code");
        type_into(&mut form, "8");
        answer(&mut form, "someone", Ok([0, 1, 2, 3, 4, 5, 6, 7]));
        assert_eq!(
            form.request(),
            Some(Request {
                host: "192.0.2.10".to_owned(),
                ps5: true,
                psn_account_id: [0, 1, 2, 3, 4, 5, 6, 7],
                pin: 12_345_678,
            })
        );
    }

    #[test]
    fn a_refused_account_shows_why_and_clears_the_one_found() {
        let mut form = Register::new(None, Kind::PS5);
        assert!(
            form.focus.is(super::Field::Address),
            "a console typed in starts on its address"
        );
        assert_eq!(form.lookup(), None, "nothing typed, nothing to look up");
        answer(&mut form, "someone", Ok([0, 1, 2, 3, 4, 5, 6, 7]));
        assert!(form.found.as_ref().is_some());
        answer(
            &mut form,
            "",
            Err(Arc::new(Error::Psn("PSN rejected that code".to_owned()))),
        );
        assert!(form.found.is_none());
        assert_eq!(form.status(), Some("psn: PSN rejected that code"));
        form.account.set_text("");
        form.focus(super::Field::Address);
        assert_eq!(form.input(&ENTER), Some(Action::Focus(super::Field::Code)));
        form.focus(super::Field::Code);
        assert_eq!(
            form.input(&ENTER),
            Some(Action::Focus(super::Field::Account))
        );
        form.focus(super::Field::Account);
        type_into(&mut form, "someone");
        assert_eq!(
            form.lookup()
                .map(|account| matches!(account, super::Account::Name(_))),
            Some(true),
            "the online id comes first"
        );
        form.look_by(super::By::Link);
        assert_eq!(
            form.lookup()
                .map(|account| matches!(account, super::Account::Link(_))),
            Some(true)
        );
    }

    #[test]
    fn enter_looks_the_account_up_and_then_registers() {
        let mut form = Register::new(Some(found("192.0.2.10")), Kind::PS4);
        type_into(&mut form, "12345678");
        form.focus(super::Field::Account);
        type_into(&mut form, "someone");
        assert_eq!(form.input(&ENTER), Some(Action::Link));
        assert!(!form.has_account());
        assert!(form.register_after_lookup().is_some());
        type_into(&mut form, "2");
        form.found(Ok([9; 8]));
        assert!(
            !form.has_account() && !form.take_register_after_lookup(),
            "an answer for the text before an edit is dropped"
        );
        assert!(form.register_after_lookup().is_some());
        form.found(Ok([0, 1, 2, 3, 4, 5, 6, 7]));
        assert!(
            form.take_register_after_lookup(),
            "the registration starts once the account is found"
        );
        assert!(
            form.request().is_some_and(|request| !request.ps5),
            "a PS4 registers as a PS4"
        );
    }
}
