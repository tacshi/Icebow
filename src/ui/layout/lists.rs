use super::*;
use crate::i18n::Tr;
use crate::i18n::tr;
use crate::ui::room;

/// Distance (in points) a mobile session list must be pulled past its top to open the Command Palette.
pub(crate) const PULL_COMMAND_THRESHOLD: f32 = 56.0;

fn ends() -> View {
    view().min_h(relative(1.0)).pt_1().justify_between().gap_3()
}

/// Stacks primary `groups` at the top and folded `folds` anchored to the bottom of a scrolling
/// list, flowing naturally with a gap once the content fills the viewport.
pub fn list_ends<G, D>(groups: impl IntoChild<G>, folds: impl IntoChild<D>) -> View {
    ends().child(groups).child(folds)
}

/// Attaches the release-past-threshold trigger for the Spotlight-style pull-down Command Palette.
///
/// On iOS, `UIScrollView` natively bounces vertically, feeds `pull_value` on every frame, and
/// reports the unclamped negative release offset in `on_scroll_drag_end`. Handling release
/// directly avoids pull-to-refresh's `contentInset.top` hold and snap-back race, so the list
/// always springs straight back to `0` on release with no sticky offset.
#[cfg(target_os = "ios")]
fn attach_pull_trigger(list: Scroll, on_pull: impl Fn() + 'static) -> Scroll {
    list.on_scroll_drag_end(move |offset: &Point<Points>| {
        if offset.y.0 <= -PULL_COMMAND_THRESHOLD {
            haptic(Haptic::Impact(HapticImpact::Light));
            on_pull();
        }
    })
}

/// Attaches the pull-down trigger on non-iOS platforms (Android's `ScrollBox` requires
/// `on_refresh` to intercept downward overscroll, and `nsh_core::scroll` clamps `ScrollDragEnd`
/// offsets to `>= 0`).
#[cfg(not(target_os = "ios"))]
fn attach_pull_trigger(list: Scroll, on_pull: impl Fn() + 'static) -> Scroll {
    let refreshing = signal(false);
    list.refresh_indicator(Some(px(PULL_COMMAND_THRESHOLD))).refreshing(move || refreshing.get()).on_refresh(
        move || {
            if !refreshing.get_untracked() {
                refreshing.set(true);
                haptic(Haptic::Impact(HapticImpact::Light));
                on_pull();
                set_timeout(Duration::from_millis(32), move || {
                    let _ = refreshing.try_set(false);
                });
            }
        },
    )
}

/// Wraps a vertical `Scroll` with a Spotlight-style pull-down gesture that reveals a centered `⌘`
/// pill in the exposed gap and invokes `on_pull` on release past [`PULL_COMMAND_THRESHOLD`].
fn pull_command_wrap(list: Scroll, on_pull: impl Fn() + 'static) -> View {
    let pull = animated_value(0.0);
    let pill_opacity = pull.node().interpolate(&[8.0, 24.0], &[0.0, 1.0]);
    let pill_scale = pull.node().interpolate(&[8.0, PULL_COMMAND_THRESHOLD], &[0.8, 1.0]);
    let pill_y = pull.node().interpolate(&[0.0, PULL_COMMAND_THRESHOLD, 120.0], &[-14.0, 12.0, 32.0]);
    let armed_opacity = pull.node().interpolate(&[PULL_COMMAND_THRESHOLD - 10.0, PULL_COMMAND_THRESHOLD], &[0.0, 1.0]);

    let pill = view()
        .test_id("pull-command-pill")
        .relative()
        .w(px(64.0))
        .h(px(32.0))
        .rounded_full()
        .overflow_hidden()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::MUTED_FG)
        .shadow_sm()
        .bind_opacity(&pill_opacity)
        .bind_translate_y(&pill_y)
        .child(icon(Icon::Command, 16.0))
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .bg(crate::ui::paint::PRIMARY)
                .text_color(crate::ui::paint::PRIMARY_FG)
                .bind_opacity(&armed_opacity)
                .child(icon(Icon::Command, 16.0)),
        );
    let pill = if reduce_motion() { pill } else { pill.bind_scale(&pill_scale) };
    let indicator = view()
        .test_id("pull-command-indicator")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .items_center()
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .child(pill);

    let list = attach_pull_trigger(list.pull_value(&pull), on_pull);

    view().flex_1().min_h(px(0.0)).relative().overflow_hidden().child(list).child(indicator)
}

fn side_list_inner<H, G, D, F, P>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
    on_pull_command: Option<P>,
) -> impl IntoElement
where
    P: Fn() + 'static,
{
    let list = scrolling()
        .flex_1()
        .min_h(px(0.0))
        .test_id("inbox")
        .label(Tr("app.layout_lists.sessions"))
        .child(list_ends(groups, folds).px_2().pb_1());
    let body = match on_pull_command {
        Some(on_pull) => pull_command_wrap(list, on_pull).into_element(),
        None => list.into_element(),
    };
    let foot = view().flex_row().items_center().px_2().py_2().child(foot);
    view().flex_1().min_h(px(0.0)).child(view().px_2().child(head)).child(body).child(foot)
}

pub fn side_list<H, G, D, F>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
) -> impl IntoElement {
    side_list_inner(head, groups, folds, foot, None::<fn()>)
}

pub fn side_list_with_pull<H, G, D, F>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
    on_pull_command: impl Fn() + 'static,
) -> impl IntoElement {
    side_list_inner(head, groups, folds, foot, Some(on_pull_command))
}

fn column_list_inner<H, G, D, P>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    on_pull_command: Option<P>,
) -> impl IntoElement
where
    P: Fn() + 'static,
{
    let measure = || view().w_full().max_w(px(room::COLUMN));
    let room = hinge::covered_below();
    let head = view().items_center().px(px(room::INSET)).child(measure().child(head));
    let list = list_ends(measure().child(groups), measure().child(folds))
        .items_center()
        .px(px(room::INSET))
        .style_with(move |s| s.pb(px(20.0 + room())));
    let scrolled = element_ref();
    runs_underneath(scrolled);
    let list = scrolling()
        .test_id("feed")
        .label(Tr("app.layout_lists.sessions"))
        .element_ref(&scrolled)
        .fading_edge_length(touch_bottom_fade)
        .child(list);
    let body = match on_pull_command {
        Some(on_pull) => pull_command_wrap(list, on_pull).into_element(),
        None => list.into_element(),
    };
    view().flex_1().min_h(px(0.0)).child(head).child(body)
}

pub fn column_list<H, G, D>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
) -> impl IntoElement {
    column_list_inner(head, groups, folds, None::<fn()>)
}

pub fn column_list_with_pull<H, G, D>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    on_pull_command: impl Fn() + 'static,
) -> impl IntoElement {
    column_list_inner(head, groups, folds, Some(on_pull_command))
}

const SEARCHES: &str = "app.keybindings_catalog.search_sessions";

/// The frame of a field that searches a list, its glyph first.
fn search_frame() -> View {
    view()
        .h(px(room::control()))
        .flex_row()
        .items_center()
        .gap_1p5()
        .pl_2p5()
        .pr_0p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Search, 15.0)))
}

/// What is typed to search a list, asking for it as `asks` and `named` so for screen readers;
/// `on_key` hears the keys pressed in it.
fn search_input(
    at: ElementRef,
    asks: impl IntoReactive<String>,
    named: impl IntoReactive<SharedString>,
    typed: impl Fn() -> String + 'static,
    on_type: impl Fn(String) + 'static,
    on_key: impl Fn(&str) + 'static,
) -> Input {
    input()
        .element_ref(&at)
        .test_id("search")
        .value(typed)
        .on_change(move |text: &str| on_type(text.to_owned()))
        .on_key_press(move |key: &str| on_key(key))
        .placeholder(asks)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(named)
        .return_key_type(ReturnKeyType::Search)
        .auto_correct(false)
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .text_size(px(if room::fingers() { 16.0 } else { 14.0 }))
}

/// Escape ends the search.
fn escape_ends(on_end: impl Fn() + 'static) -> impl Fn(&str) {
    move |key| {
        if key == "Escape" {
            on_end();
        }
    }
}

fn stop_searching(on_end: impl Fn() + Copy + 'static) -> ButtonElement {
    small_icon_button_sized(Icon::Close, room::control() - 6.0, || tr("app.layout_lists.stop_searching"))
        .on_press(on_end)
        .nav_focus_in_scope(1, 50, false, move || {
            on_end();
            true
        })
}

/// The field that searches a list, brought by a button: it takes the keyboard as it comes, and its
/// cross puts it away.
pub fn search_field(
    at: ElementRef,
    typed: impl Fn() -> String + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    search_frame()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .focus_within(|s| s.border_color(crate::ui::paint::RING))
        .child(
            search_input(
                at,
                crate::i18n::Tr("common.search"),
                crate::i18n::l(SEARCHES),
                typed,
                on_type,
                escape_ends(on_end),
            )
            .auto_focus(true),
        )
        .child(stop_searching(on_end))
}

/// The field that finds words in what is shown, called `named`: it takes the keyboard as it comes.
/// Return goes on, with `along` beside what is typed, and its cross puts it away.
pub fn find_field<M>(
    at: ElementRef,
    named: impl Fn() -> SharedString + Copy + 'static,
    typed: impl Fn() -> String + 'static,
    on_type: impl Fn(String) + 'static,
    on_next: impl Fn() + 'static,
    along: impl IntoChild<M>,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    search_frame()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .focus_within(|s| s.border_color(crate::ui::paint::RING))
        .child(
            search_input(at, move || named().to_string(), named, typed, on_type, escape_ends(on_end))
                .auto_focus(true)
                .submit_behavior(SubmitBehavior::Submit)
                .on_submit(move |_: &str| on_next()),
        )
        .child(along)
        .child(stop_searching(on_end))
}

/// The field that searches the list under it, with a reactive placeholder and screen-reader label
/// (`Search` / `Search Rex`): quiet until it is pointed at, focused, or holding a query. On touch,
/// the keyboard's Search key puts the keyboard away.
pub fn side_search_with(
    at: ElementRef,
    placeholder: impl Fn() -> SharedString + Copy + 'static,
    named: impl Fn() -> SharedString + Copy + 'static,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    let submits = if is_desktop() { SubmitBehavior::Submit } else { SubmitBehavior::BlurAndSubmit };
    let wash = || if is_desktop() && room::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted };
    search_frame()
        .border_color(|| theme().border.opacity(0.0))
        .style_when(move || !typed().is_empty(), move |s| s.bg(wash))
        .hover(move |s| s.bg(wash))
        .focus_within(|s| s.bg(crate::ui::paint::CARD).border_color(crate::ui::paint::RING))
        .child(
            search_input(at, move || placeholder().to_string(), named, typed, on_type, escape_ends(on_end))
                .submit_behavior(submits),
        )
        .child(when(move || !typed().is_empty(), move || stop_searching(on_end)))
}

/// A field that searches, called `named` for screen readers: quiet, its glyph and Search, until it
/// is pointed at or typed in. Its cross, there while something is typed, clears it.
pub fn quiet_search(
    at: ElementRef,
    named: impl IntoReactive<SharedString>,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    keyed_search(at, named, typed, on_type, on_end, escape_ends(on_end), false)
}

/// [`quiet_search`] whose keys go to `on_key`, Enter among them, keeping the keyboard after it;
/// it takes the keyboard as it comes when `takes`.
pub fn keyed_search(
    at: ElementRef,
    named: impl IntoReactive<SharedString>,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
    on_key: impl Fn(&str) + 'static,
    takes: bool,
) -> View {
    search_frame()
        .border_color(|| theme().border.opacity(0.0))
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .focus_within(|s| s.bg(crate::ui::paint::CARD).border_color(crate::ui::paint::RING))
        .child(
            search_input(at, crate::i18n::Tr("common.search"), named, typed, on_type, on_key)
                .auto_focus(takes)
                .submit_behavior(SubmitBehavior::Submit),
        )
        .child(when(move || !typed().is_empty(), move || stop_searching(on_end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_search_is_quiet_at_rest_frames_on_focus_and_tints_active_query() {
        use nsh_core::{
            ApproxTextEngine, Core, EventKind, EventPayload, MountItem, ViewStyle,
            element::{Environment, Root},
            platform::{Idiom, Os},
            tailwind::state::FOCUSED,
        };

        #[component]
        fn SearchBench() -> impl IntoElement {
            let query = signal(String::new());
            side_search_with(
                element_ref(),
                || "Search Rex".into(),
                || "Search Rex sessions".into(),
                move || query.get(),
                move |text| query.set(text),
                move || query.set(String::new()),
            )
            .test_id("side-search")
        }

        let style_of = |items: &[MountItem], target: nsh_core::NodeId| -> Option<ViewStyle> {
            items.iter().rev().find_map(|item| match item {
                MountItem::ViewStyle { id, style } if *id == target => Some((**style).clone()),
                _ => None,
            })
        };

        for (os, idiom) in
            [(Os::Ios, Idiom::Phone), (Os::Android, Idiom::Phone), (Os::Ios, Idiom::Pad), (Os::MacOs, Idiom::Desktop)]
        {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(200.0)));
            core.set_environment(Environment { os, idiom, ..Default::default() });
            core.mount_root(&Root::of::<SearchBench>());
            let initial = core.commit().expect("commit initial layout");

            let find_id = |test_id: &str| {
                initial
                    .items
                    .iter()
                    .find_map(|item| match item {
                        MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => Some(*id),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{os:?} ({idiom:?}): missing test_id `{test_id}`"))
            };
            let frame_id = find_id("side-search");
            let input_id = find_id("search");

            let resting = style_of(&initial.items, frame_id).expect("resting frame style");
            assert!(
                resting.background_color.is_transparent(),
                "{os:?} ({idiom:?}): search box should have no solid fill at rest, got {:?}",
                resting.background_color
            );
            assert!(
                !resting.borders.is_visible(),
                "{os:?} ({idiom:?}): search box should have no resting border, got {:?}",
                resting.borders
            );

            core.set_states(input_id, FOCUSED);
            let focused_batch = core.commit().expect("commit focused layout");
            let focused = style_of(&focused_batch.items, frame_id).expect("focused frame style");
            assert!(
                !focused.background_color.is_transparent(),
                "{os:?} ({idiom:?}): focused search box should paint its card surface"
            );
            assert!(
                focused.borders.is_visible(),
                "{os:?} ({idiom:?}): focused search box should show its focus ring border"
            );

            core.set_states(input_id, 0);
            // Blurs wait for the next display frame (`blur_held`) in case focus moves in two messages.
            core.run_frame(nsh_core::time::now());
            let blurred_batch = core.commit().expect("commit blurred layout");
            let blurred = style_of(&blurred_batch.items, frame_id).expect("blurred frame style");
            assert!(
                blurred.background_color.is_transparent(),
                "{os:?} ({idiom:?}): blurred empty search box should clear its fill"
            );
            assert!(!blurred.borders.is_visible(), "{os:?} ({idiom:?}): blurred search box should clear its border");

            // Focus and enter a query: focused CARD + RING must still win while typing.
            core.set_states(input_id, FOCUSED);
            let _ = core.commit().expect("commit refocused layout");
            assert!(
                core.component_event(
                    input_id,
                    EventKind::ChangeText,
                    &EventPayload::Text { text: "rex".into(), count: 1 }
                ),
                "{os:?} ({idiom:?}): input should handle text change"
            );
            let typed_batch = core.commit().expect("commit typed layout");
            let focused_active = style_of(&typed_batch.items, frame_id).unwrap_or_else(|| focused.clone());
            assert_eq!(
                focused_active.background_color, focused.background_color,
                "{os:?} ({idiom:?}): focused search box with text should keep its card fill"
            );
            assert!(
                focused_active.borders.is_visible(),
                "{os:?} ({idiom:?}): focused search box with text should keep its focus ring border"
            );

            // Blur with text still present (e.g. touch Search key `BlurAndSubmit`): keep a muted wash.
            core.set_states(input_id, 0);
            core.run_frame(nsh_core::time::now());
            let active_blurred_batch = core.commit().expect("commit active blurred layout");
            let active_blurred = style_of(&active_blurred_batch.items, frame_id).expect("active blurred frame style");
            assert!(
                !active_blurred.background_color.is_transparent(),
                "{os:?} ({idiom:?}): blurred search box with an active query should paint a muted wash"
            );
            assert_ne!(
                active_blurred.background_color, focused.background_color,
                "{os:?} ({idiom:?}): active blurred search box should use a muted wash rather than the focused card fill"
            );
            assert!(
                !active_blurred.borders.is_visible(),
                "{os:?} ({idiom:?}): blurred active search box should clear its focus ring border"
            );

            // Clearing the query while blurred returns the box to transparent at rest.
            assert!(
                core.component_event(
                    input_id,
                    EventKind::ChangeText,
                    &EventPayload::Text { text: String::new(), count: 2 }
                ),
                "{os:?} ({idiom:?}): input should handle clearing text"
            );
            let cleared_batch = core.commit().expect("commit cleared layout");
            let cleared = style_of(&cleared_batch.items, frame_id).expect("cleared frame style");
            assert!(
                cleared.background_color.is_transparent(),
                "{os:?} ({idiom:?}): cleared search box should return to transparent at rest"
            );
            assert!(
                !cleared.borders.is_visible(),
                "{os:?} ({idiom:?}): cleared search box should have no resting border"
            );
        }
    }
}
