use crate::app::{App, AppMsg};
use crate::find_bar::FindBar;
use crate::latex_completion::LatexCompletionController;
use crate::safe_send::SafeSender;
use relm4::ComponentSender;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk, glib};

pub(super) fn install_keyboard_controller(
    root: &adw::ApplicationWindow,
    source_view: &sourceview5::View,
    find_bar: Option<FindBar>,
    completion: Option<LatexCompletionController>,
    sender: ComponentSender<App>,
) {
    let key_controller = gtk::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let escape_sender = sender;
    let arrow_view = source_view.clone();
    let key_root = root.clone();
    key_controller.connect_key_pressed(move |_, key, _, modifiers| {
        if key == gdk::Key::Escape {
            let focus = gtk::prelude::GtkWindowExt::focus(&key_root);
            if let (Some(find_bar), Some(focus)) = (&find_bar, focus.as_ref())
                && find_bar.owns_widget(focus)
            {
                return glib::Propagation::Proceed;
            }
            if let (Some(completion), Some(focus)) = (&completion, focus.as_ref()) {
                let editor = arrow_view.upcast_ref::<gtk::Widget>();
                if (focus == editor || focus.is_ancestor(editor)) && completion.is_active() {
                    return glib::Propagation::Proceed;
                }
            }
            escape_sender.send_or_ignore(AppMsg::EscapePressed);
            return glib::Propagation::Stop;
        }
        let arrow = matches!(
            key,
            gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down
        );
        if !arrow || gtk::prelude::GtkWindowExt::focus(&key_root).is_some() {
            return glib::Propagation::Proceed;
        }

        let extend = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        let word = modifiers.contains(gdk::ModifierType::CONTROL_MASK)
            || modifiers.contains(gdk::ModifierType::ALT_MASK);
        let (step, count) = match key {
            gdk::Key::Left => (
                if word {
                    gtk::MovementStep::Words
                } else {
                    gtk::MovementStep::LogicalPositions
                },
                -1,
            ),
            gdk::Key::Right => (
                if word {
                    gtk::MovementStep::Words
                } else {
                    gtk::MovementStep::LogicalPositions
                },
                1,
            ),
            gdk::Key::Up => (gtk::MovementStep::DisplayLines, -1),
            gdk::Key::Down => (gtk::MovementStep::DisplayLines, 1),
            _ => return glib::Propagation::Proceed,
        };
        arrow_view.grab_focus();
        arrow_view.emit_move_cursor(step, count, extend);
        glib::Propagation::Stop
    });
    root.add_controller(key_controller);
}
