//! How katplay looks: its colors over katui's dark theme, and the small pieces every
//! screen shares.

use katui::draw::{Paint, Rgba};
use katui::proto::probe::CellPixels;
use katui::ui::{Align, Element, Length};
use katui::widgets::Theme;

use crate::console::State;

/// The most key hints one row holds before the next row starts.
const HINTS_PER_ROW: usize = 4;

pub(crate) const READY: Rgba = Rgba::solid(79, 209, 139);
pub(crate) const RESTING: Rgba = Rgba::solid(242, 184, 75);

/// katui's dark theme in katplay's colors.
pub(crate) fn theme(cell: CellPixels) -> Theme {
    Theme {
        background: Paint::Solid(Rgba::solid(18, 24, 41)),
        raised: Paint::Solid(Rgba::solid(26, 34, 56)),
        highlight: Paint::Solid(Rgba::solid(38, 50, 86)),
        border: Paint::Solid(Rgba::solid(47, 59, 97)),
        text: Rgba::solid(230, 234, 245),
        muted: Rgba::solid(141, 151, 181),
        accent: Rgba::solid(61, 123, 255),
        on_accent: Rgba::solid(255, 255, 255),
        danger: Rgba::solid(255, 120, 120),
        ..Theme::dark(cell)
    }
}

/// The color of a console's state; `None` is a console that is not on the network.
pub(crate) fn state_color(state: Option<State>) -> Rgba {
    match state {
        Some(State::Ready) => READY,
        Some(State::Standby) => RESTING,
        Some(State::Unknown) | None => Theme::current().muted,
    }
}

/// A round dot in `color`, as tall as a small letter.
pub(crate) fn dot<M>(color: Rgba) -> Element<M> {
    let side = Theme::current().small() * 0.6;
    Element::row([])
        .size(Length::Px(side), Length::Px(side))
        .radius(side / 2.0)
        .background(Paint::Solid(color))
}

/// Small text in `color`.
pub(crate) fn small<M>(text: impl Into<std::sync::Arc<str>>, color: Rgba) -> Element<M> {
    Element::text(text)
        .font_size(Theme::current().small())
        .color(color)
}

/// Text that says what went wrong.
pub(crate) fn problem<M>(text: impl Into<std::sync::Arc<str>>) -> Element<M> {
    let theme = Theme::current();
    Element::text(text)
        .font_size(theme.body())
        .color(theme.danger)
}

/// Key hints in rows that fit a narrow column: each key as a key cap and what it does.
pub(crate) fn keys<M>(hints: &[(&str, &str)]) -> Element<M> {
    let theme = Theme::current();
    let rows = hints
        .chunks(HINTS_PER_ROW)
        .map(katui::widgets::key_hints::<M>);
    Element::column(rows).gap(theme.cell_height() * 0.4)
}

/// The column every screen is laid out in, centered on the page.
pub(crate) fn column<M>(children: impl IntoIterator<Item = Element<M>>) -> Element<M> {
    let theme = Theme::current();
    Element::column(children)
        .gap(theme.cell_height() * 0.8)
        .width(theme.columns(72.0))
}

/// The page around a screen's column.
pub(crate) fn screen<M>(content: Element<M>) -> Element<M> {
    katui::widgets::page([content])
        .align(Align::Center)
        .padding(Theme::current().cell_height() * 2.0)
}
