//! The keyboard's place: what Slint has no public API for. See `ui/focus.slint`.
//!
//! Slint is pinned to an exact version, so its private API cannot change by itself.

use std::{cell::RefCell, rc::Rc, time::Duration};

use slint::{
    ComponentHandle, Model, Timer,
    private_unstable_api::re_exports::{
        FocusReason, ItemRc, ItemWeak, TextInput, WindowInner, ensure_item_tree_instantiated,
    },
};

use super::{Focus, MainWindow};

/// Dialogs and menus open over each other two or three deep.
const DEPTH: usize = 8;

pub fn bind(ui: &MainWindow) {
    let focus = ui.global::<Focus>();
    let openers = Rc::new(RefCell::new(Vec::<ItemWeak>::new()));

    let weak = ui.as_weak();
    let stack = openers.clone();
    focus.on_remember(move || {
        if let Some(item) = weak.upgrade().and_then(|ui| focused(&ui)) {
            let mut stack = stack.borrow_mut();
            if stack.len() == DEPTH {
                stack.remove(0);
            }
            stack.push(item.downgrade());
        }
    });
    let weak = ui.as_weak();
    let stack = openers.clone();
    focus.on_restore(move || {
        let Some(ui) = weak.upgrade() else { return false };
        let window = WindowInner::from_pub(ui.window());
        build(window);
        loop {
            let Some(item) = stack.borrow_mut().pop() else { return false };
            let Some(item) = item.upgrade().filter(ItemRc::is_visible) else { continue };
            window.set_focus_item(&item, true, FocusReason::Programmatic);
            // A control that is disabled by now passes the keyboard on to who knows where.
            if focused(&ui).is_some_and(|now| now == item) {
                return true;
            }
        }
    });
    let stack = openers.clone();
    focus.on_forget(move || stack.borrow_mut().clear());
    let weak = ui.as_weak();
    focus.on_step(move |forward| {
        if let Some(ui) = weak.upgrade() {
            let window = WindowInner::from_pub(ui.window());
            build(window);
            if forward {
                window.focus_next_item();
            } else {
                window.focus_previous_item();
            }
        }
    });
    let weak = ui.as_weak();
    focus.on_land(move || {
        let Some(ui) = weak.upgrade() else { return };
        ui.global::<Focus>().set_landing(true);
        let (weak, from) = (weak.clone(), focused(&ui).map(|item| item.downgrade()));
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                let focus = ui.global::<Focus>();
                focus.set_landing(false);
                if focused(&ui).map(|item| item.downgrade()) == from {
                    focus.invoke_step(true);
                }
            }
        });
    });
    let weak = ui.as_weak();
    focus.on_settle(move || {
        let weak = weak.clone();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                rescue(&ui);
            }
        });
    });
    let weak = ui.as_weak();
    focus.on_locate(move || {
        if let Some(ui) = weak.upgrade()
            && let Some(item) = focused(&ui)
        {
            let middle = item.map_to_window(item.geometry().center());
            let focus = ui.global::<Focus>();
            focus.set_at_x(middle.x);
            focus.set_at_y(middle.y);
        }
    });
    let weak = ui.as_weak();
    focus.on_typing(move || weak.upgrade().is_some_and(|ui| typing(&ui)));
    focus.on_next_region(|from, forward, open| {
        next_region(from, forward, &open.iter().collect::<Vec<_>>())
    });
}

/// Makes the controls that have just come up exist. Slint's own `ensure_tree_instantiated` also
/// runs the `changed` handlers, and panics when it is called from one.
fn build(window: &WindowInner) {
    let Some(component) = window.try_component() else { return };
    // What appears can hold more that has yet to.
    for _ in 0..DEPTH {
        if !ensure_item_tree_instantiated(&component) {
            break;
        }
    }
}

fn focused(ui: &MainWindow) -> Option<ItemRc> {
    WindowInner::from_pub(ui.window()).focus_item.borrow().upgrade()
}

/// Whether the keyboard is in a text field, the window's own or a standard one.
fn typing(ui: &MainWindow) -> bool {
    focused(ui)
        .and_then(|item| item.downcast::<TextInput>())
        .is_some_and(|input| !input.as_pin_ref().read_only())
}

/// Keeps `in-text` right. Slint does not tell when the keyboard moves.
pub fn follow_typing(ui: &MainWindow) {
    ui.global::<Focus>().set_in_text(typing(ui));
}

/// A control can vanish with the keyboard on it: a row that is gone, a panel that closed.
/// Keys would reach nothing after that, not even Escape. Slint takes the keyboard off what is
/// hidden, so `None` covers that too.
pub fn rescue(ui: &MainWindow) {
    build(WindowInner::from_pub(ui.window()));
    if focused(ui).is_none() {
        ui.invoke_return_focus();
    }
    // The keyboard can leave a popover before it closes, which then has nothing to give back.
    ui.invoke_forget_openers();
}

/// What VoiceOver reads when the keyboard is where it is now, for the smoke test. Slint works it
/// out in its AccessKit adapter, which has no public way in.
#[cfg(debug_assertions)]
#[derive(Clone)]
pub struct Voice {
    /// What has the keyboard, which can be a part of what is read. Weak, or it would never go.
    pub item: Option<ItemWeak>,
    pub role: String,
    pub label: String,
    /// The names of everything it is in, from the window down.
    pub path: Vec<String>,
}

#[cfg(debug_assertions)]
impl Voice {
    pub fn inside(&self, name: &str) -> bool {
        self.path.iter().any(|part| part == name)
    }
}

#[cfg(debug_assertions)]
impl std::fmt::Debug for Voice {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(out, "{} “{}” in {:?}", self.role, self.label, self.path)
    }
}

#[cfg(debug_assertions)]
pub fn voice(ui: &MainWindow) -> Voice {
    use slint::private_unstable_api::re_exports::AccessibleStringProperty::{DelegateFocus, Label};

    fn children(item: &ItemRc) -> impl Iterator<Item = ItemRc> {
        std::iter::successors(item.first_child(), ItemRc::next_sibling)
    }
    /// The items from here down to the one that has the keyboard.
    fn down_to(item: &ItemRc, target: &ItemRc, path: &mut Vec<ItemRc>) -> bool {
        path.push(item.clone());
        if item == target || children(item).any(|child| down_to(&child, target, path)) {
            return true;
        }
        path.pop();
        false
    }
    /// The accessible items in here, but not in each other.
    fn choices(item: &ItemRc, found: &mut Vec<ItemRc>) {
        for child in children(item) {
            if child.is_accessible() { found.push(child) } else { choices(&child, found) }
        }
    }
    let text = |item: &ItemRc, property| item.accessible_string_property(property).unwrap_or_default().to_string();

    let item = focused(ui);
    let mut path = Vec::new();
    if let Some(item) = &item {
        let window = WindowInner::from_pub(ui.window());
        down_to(&ItemRc::new_root(window.component()), item, &mut path);
    }
    path.retain(ItemRc::is_accessible);
    if let Some(index) = path.last().and_then(|item| text(item, DelegateFocus).parse().ok()) {
        let mut found = Vec::new();
        choices(&path[path.len() - 1], &mut found);
        path.extend(found.into_iter().nth(index));
    }
    Voice {
        item: item.map(|item| item.downgrade()),
        role: path.last().map(|item| item.accessible_role().to_string()).unwrap_or_default(),
        label: path.last().map(|item| text(item, Label)).unwrap_or_default(),
        path: path.iter().map(|item| text(item, Label)).collect(),
    }
}

/// The first control whose name starts like this, and where it is in the window: x, y, width and
/// height. Also what VoiceOver could find, so the smoke test cannot use what has no name.
#[cfg(debug_assertions)]
pub fn find(ui: &MainWindow, name: &str) -> Option<(String, [f32; 4])> {
    use slint::private_unstable_api::re_exports::AccessibleStringProperty::Label;

    fn search(item: &ItemRc, name: &str) -> Option<(String, [f32; 4])> {
        if !item.is_visible() {
            return None;
        }
        if item.is_accessible() {
            let label = item.accessible_string_property(Label).unwrap_or_default();
            if label.starts_with(name) {
                let area = item.geometry();
                let at = item.map_to_window(area.origin);
                return Some((label.to_string(), [at.x, at.y, area.width(), area.height()]));
            }
        }
        std::iter::successors(item.first_child(), ItemRc::next_sibling)
            .find_map(|child| search(&child, name))
    }
    let window = WindowInner::from_pub(ui.window());
    build(window);
    search(&ItemRc::new_root(window.component()), name)
}

/// Something VoiceOver could find in the window.
#[cfg(debug_assertions)]
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub role: String,
    pub label: String,
    /// What else is read: its value, and whether it is on, selected, open or disabled.
    pub state: String,
    /// x, y, width and height in the window.
    pub area: [f32; 4],
    /// The names of everything it is in, from the window down.
    pub path: Vec<String>,
    /// Something else lies over its middle, or the middle is out of the window.
    pub covered: bool,
}

#[cfg(debug_assertions)]
impl Control {
    pub fn middle(&self) -> (f32, f32) {
        let [x, y, width, height] = self.area;
        (x + width / 2.0, y + height / 2.0)
    }

    fn holds(&self, (x, y): (f32, f32)) -> bool {
        let [left, top, width, height] = self.area;
        (left..left + width).contains(&x) && (top..top + height).contains(&y)
    }
}

/// Every control in view, from the back to the front.
#[cfg(debug_assertions)]
pub fn controls(ui: &MainWindow) -> Vec<Control> {
    use slint::private_unstable_api::re_exports::AccessibleStringProperty::{
        Checkable, Checked, Enabled, Expanded, ItemSelected, Label, Value,
    };

    struct Walk {
        found: Vec<Control>,
        /// Where the controls inside each one end.
        ends: Vec<usize>,
        path: Vec<String>,
    }
    fn walk(item: &ItemRc, into: &mut Walk) {
        if !item.is_visible() {
            return;
        }
        let mut own = None;
        if item.is_accessible() {
            let text = |property| item.accessible_string_property(property).unwrap_or_default().to_string();
            let mut state = vec![text(Value)];
            // Slint has every button say that it is not checked.
            let role = item.accessible_role().to_string();
            let checkable = text(Checkable) == "true" || matches!(role.as_str(), "checkbox" | "switch");
            for (property, value, word) in [
                (Checked, "true", "on"),
                (Checked, "false", "off"),
                (ItemSelected, "true", "selected"),
                (Expanded, "true", "open"),
                (Enabled, "false", "disabled"),
            ] {
                if text(property) == value && (word != "off" || checkable) {
                    state.push(word.into());
                }
            }
            state.retain(|part| !part.is_empty());
            let area = item.geometry();
            // Also right for what is in an open list.
            let at = item.map_to_native_window(area.origin);
            let label = text(Label);
            own = Some(into.found.len());
            into.found.push(Control {
                role,
                label: label.clone(),
                state: state.join(", "),
                area: [at.x, at.y, area.width(), area.height()],
                path: into.path.clone(),
                covered: false,
            });
            into.ends.push(0);
            into.path.push(label);
        }
        for child in std::iter::successors(item.first_child(), ItemRc::next_sibling) {
            walk(&child, into);
        }
        if let Some(own) = own {
            into.ends[own] = into.found.len();
            into.path.pop();
        }
    }

    let window = WindowInner::from_pub(ui.window());
    build(window);
    let mut all = Walk { found: vec![], ends: vec![], path: vec![] };
    walk(&ItemRc::new_root(window.component()), &mut all);
    for popup in window.active_popups().iter() {
        walk(&ItemRc::new_root(popup.component.clone()), &mut all);
    }
    let size = ui.window().size().to_logical(ui.window().scale_factor());
    for (index, end) in all.ends.iter().enumerate() {
        let middle = all.found[index].middle();
        let inside = (0.0..size.width).contains(&middle.0) && (0.0..size.height).contains(&middle.1);
        all.found[index].covered = !inside || all.found[*end..].iter().any(|over| over.holds(middle));
    }
    all.found
}

/// The next open region, around the end. From -1, outside them all, the first or the last.
fn next_region(from: i32, forward: bool, open: &[bool]) -> i32 {
    let count = open.len() as i32;
    let start = if from < 0 && !forward { 0 } else { from };
    (1..=count)
        .map(|by| (start + if forward { by } else { -by }).rem_euclid(count))
        .find(|&region| open[region as usize])
        .unwrap_or(from)
}

#[cfg(test)]
mod tests {
    use super::next_region;

    #[test]
    fn regions_go_around_and_skip_what_is_hidden() {
        let open = [true, true, false, true, true, false];
        assert_eq!(next_region(1, true, &open), 3);
        assert_eq!(next_region(4, true, &open), 0);
        assert_eq!(next_region(0, false, &open), 4);
        assert_eq!(next_region(3, false, &open), 1);
        assert_eq!(next_region(-1, true, &open), 0);
        assert_eq!(next_region(-1, false, &open), 4);
        assert_eq!(next_region(1, true, &[false, true]), 1);
        assert_eq!(next_region(1, true, &[false, false]), 1);
        assert_eq!(next_region(0, true, &[]), 0);
    }
}
