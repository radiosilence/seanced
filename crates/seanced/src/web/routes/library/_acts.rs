//! The buttons for what can be done to albums: the same above the list, for those ticked, as on an open album.

use std::fmt::Display;

use koan_kit_web as kit;

use super::_actions::apply::Convert;
use super::_actions::preview::Preview;
use crate::web::state::library::action::Action;

/// The buttons for the albums that one form names. While one works, the others of its group wait.
pub(super) struct Acts<'a> {
    pub(super) form: &'a str,
    pub(super) group: &'a str,
}

impl<'a> Acts<'a> {
    pub(super) fn post(&self, label: &'a str, to: impl Display) -> kit::Button<'a> {
        let button = kit::Button::bordered(label).post(to);
        button.sends(self.form).busy_key(self.group)
    }

    /// Opens the form in which `action` is asked for.
    pub(super) fn open(&self, action: Action, form: impl Display) -> kit::Button<'a> {
        let button = kit::Button::bordered(action.name()).get(form);
        button.busy_key(self.group)
    }

    /// Shows what `action` would change.
    pub(super) fn preview(&self, action: Action) -> kit::Button<'a> {
        self.post(action.name(), Preview::at(action))
    }

    pub(super) fn credit(&self) -> kit::Combo<'a> {
        let split = kit::Input::text("split")
            .placeholder("split on")
            .label("Separator to split artist credits on")
            .autocomplete("off")
            .attr("form", self.form)
            .attr(
                "title",
                "Split each credit on this, as typed, for artists the library holds nothing else by",
            )
            .datastar(
                "on:keydown",
                "evt.key == 'Enter' && (evt.preventDefault(), el.nextElementSibling.click())",
            );
        kit::Combo::new(split, self.preview(Action::Credit)).class("max-w-full")
    }

    pub(super) fn convert(&self, question: &'a str) -> kit::Button<'a> {
        self.post(Action::Convert.name(), Convert::at())
            .confirm(question, "Convert")
            .detail(Action::Convert.about())
    }
}
