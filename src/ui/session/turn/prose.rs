use crate::ui::room;
use std::{rc::Rc, time::Duration};

use icebow_proto::Quote;
use nsh_base::{
    ButtonElement, TextViewElement, TextViewLinkPressEvent, TextViewLinks, TextViewSelectionEvent, TextViewStyles,
    button as base_button, text_view,
    text_view::{Block as TextBlock, CodeBlock, Document},
    theme,
};
use nsh_core::{
    element::{Style, StyleRefinement, desktop::MenuItem},
    keymap::{Modifiers, When},
    platform::Os,
    prelude::*,
};

use crate::{
    i18n::{Tr, l, tr, tr_string},
    ui::{
        button::{commit_icon_button, focus_ring},
        icons::{Icon, icon, icon_of},
        layout::kept_in_view,
        line::{LineField, ReplyNames, reply_field},
        motion,
        text::{Type, label, quoted, selection_menu},
    },
};

const SHELLS: [&str; 11] = ["sh", "bash", "zsh", "shell", "fish", "powershell", "pwsh", "ps1", "cmd", "bat", "batch"];
const CODE_SIZE: f32 = 13.0;
const CODE_LINE: f32 = 1.6;
const CODE_LINE_HEIGHT: f32 = CODE_SIZE * CODE_LINE;
const CODE_ACTIONS_INSET: f32 = 6.0;
const CODE_ACTION_SIZE: f32 = 24.0;
const CODE_COPIED: Duration = Duration::from_millis(1500);
const QUOTE_WIDTH: f32 = 84.0;
const QUOTE_HEIGHT: f32 = 30.0;
const SELECTION_BAR_GAP: f32 = 4.0;
const SELECTION_WITH_ACTIONS_WIDTH: f32 = QUOTE_WIDTH + SELECTION_BAR_GAP + QUOTE_HEIGHT;
const REPLY_WIDTH: f32 = 320.0;
const LINGER: Duration = Duration::from_millis(400);

pub(crate) fn is_shell_language(language: Option<&str>) -> bool {
    let Some(lang) = language.map(str::trim).filter(|lang| !lang.is_empty()) else {
        return false;
    };
    SHELLS.iter().any(|shell| shell.eq_ignore_ascii_case(lang))
}

fn trimmed_code(code: &str) -> &str {
    code.strip_suffix('\n').unwrap_or(code)
}

fn code_line_numbers(code: &str) -> String {
    let lines = trimmed_code(code).split('\n').count().max(1);
    let mut out = String::with_capacity(lines * 4);
    for n in 1..=lines {
        if n > 1 {
            out.push('\n');
        }
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{n}"));
    }
    out
}

fn mono_font() -> SharedString {
    theme().font_mono.clone().unwrap_or_else(|| SharedString::from("monospace"))
}

fn code_action_button(
    icon_el: impl IntoElement,
    label_fn: impl Fn() -> SharedString + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let slop = if room::fingers() { ((room::touch_target() - CODE_ACTION_SIZE) / 2.0).max(0.0) } else { 0.0 };
    base_button()
        .w(px(CODE_ACTION_SIZE))
        .h(px(CODE_ACTION_SIZE))
        .hit_slop(EdgeInsets::all(px(slop)))
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .text_color(crate::ui::paint::MUTED_FG)
        .hover(|s| s.bg(|| theme().accent).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(|| theme().accent.opacity(0.8)).scale(motion::press_scale(true)))
        .focus_visible(focus_ring)
        .transition_transform()
        .duration(motion::duration_ms(motion::INSTANT))
        .ease_out()
        .accessibility_label(move || Some(label_fn()))
        .on_press(on_press)
        .child(icon_el)
}

fn code_block_view(code: &CodeBlock, on_run: Option<impl Fn(SharedString) + Copy + 'static>) -> AnyElement {
    let hover = is_desktop();
    let copied = signal(false);
    let copy_text = code.code.clone();
    let copy_btn = code_action_button(
        icon_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, 14.0),
        move || if copied.get() { tr("common.copied") } else { tr("common.copy") },
        move || {
            drop(set_clipboard_text(copy_text.clone()));
            copied.set(true);
            spawn(async move {
                timer(CODE_COPIED).await;
                let _ = copied.try_set(false);
            });
        },
    );
    let run_btn = on_run.filter(|_| is_shell_language(code.language.as_deref())).map(|run| {
        let command: SharedString = code.code.clone().into();
        code_action_button(icon(Icon::Run, 14.0), l("sessions.turn.prose.run"), move || run(command.clone()))
    });
    let header = view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .when(hover, |h| {
            h.absolute()
                .top(px(CODE_ACTIONS_INSET))
                .right(px(CODE_ACTIONS_INSET))
                .rounded(px(6.0))
                .bg(crate::ui::paint::MUTED)
                .opacity(0.0)
                .group_hover(|s| s.opacity(1.0))
                .focus_within(|s| s.opacity(1.0))
                .transition_opacity()
                .duration(motion::duration_ms(motion::INSTANT))
        })
        .when(!hover, |h| h.justify_end().pt(px(CODE_ACTIONS_INSET)).px(px(CODE_ACTIONS_INSET)))
        .child(copy_btn)
        .child(run_btn);
    let (above, over) = if hover { (None, Some(header)) } else { (Some(header), None) };
    let top_pad = if above.is_some() { 4.0 } else { 14.0 };

    let numbers = text(code_line_numbers(&code.code))
        .font_family(mono_font)
        .text_size(px(CODE_SIZE))
        .line_height(px(CODE_LINE_HEIGHT))
        .tabular_nums()
        .text_right()
        .text_color(crate::ui::paint::MUTED_FG)
        .selectable(false);
    let gutter = view().flex_none().items_end().pl(px(14.0)).pr(px(12.0)).pt(px(top_pad)).pb(px(14.0)).child(numbers);

    let mut inner_code = code.clone();
    inner_code.code = trimmed_code(&code.code).to_owned();
    let inner_doc = Document::new(vec![TextBlock::CodeBlock(inner_code)]);
    let inner = text_view().document(move || Some(inner_doc.clone())).styles(move || TextViewStyles {
        code_block: Some(
            Style::from(StyleRefinement::default().border(px(0.0)).rounded(px(0.0)).bg(theme().muted.opacity(0.0)))
                .into(),
        ),
        code_block_code: Some(
            Style::from(StyleRefinement::default().pl(px(12.0)).pr(px(16.0)).pt(px(top_pad)).pb(px(14.0))).into(),
        ),
        ..TextViewStyles::default()
    });
    let right_fade = view()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(16.0))
        .pointer_events(PointerEvents::None)
        .bg_linear_to_r()
        .gradient_from(|| theme().muted.opacity(0.0))
        .gradient_to(|| theme().muted);
    let body = view()
        .flex_row()
        .items_start()
        .child(gutter)
        .child(view().relative().flex_1().min_w(px(0.0)).overflow_hidden().child(inner).child(right_fade));

    view()
        .relative()
        .flex_col()
        .overflow_hidden()
        .when(hover, |b| b.group())
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::MUTED)
        .text_size(px(CODE_SIZE))
        .line_height(px(CODE_LINE_HEIGHT))
        .child(above)
        .child(body)
        .child(over)
        .into_element()
}

pub(super) fn numbered_code_blocks(shown: TextViewElement) -> TextViewElement {
    shown.render_code_block(|code: &CodeBlock| code_block_view(code, None::<fn(SharedString)>))
}

pub(super) fn runnable(shown: TextViewElement, on_run: impl Fn(SharedString) + Copy + 'static) -> TextViewElement {
    shown.render_code_block(move |code: &CodeBlock| code_block_view(code, Some(on_run)))
}

pub type LinkHandler = Rc<dyn Fn(&str, Option<&str>, Modifiers) -> bool>;

#[derive(Clone)]
pub struct OpenLink(pub LinkHandler);

#[derive(Clone, Copy)]
pub struct QuoteCover(Memo<bool>);

impl QuoteCover {
    pub fn new(covered: impl Fn() -> bool + 'static) -> Self {
        Self(computed(covered))
    }

    pub fn get(self) -> bool {
        self.0.get()
    }

    pub fn get_untracked(self) -> bool {
        self.0.get_untracked()
    }
}

#[derive(Clone, Copy)]
pub struct Quoting {
    active: Signal<usize>,
    kept: Stored<usize>,
}

impl Default for Quoting {
    fn default() -> Self {
        Self::new()
    }
}

impl Quoting {
    pub fn new() -> Self {
        Self { active: signal(0), kept: stored(0) }
    }

    pub fn active(self) -> bool {
        self.active.get() > 0
    }

    fn set(self, now: bool) {
        if let Some(next) = self.kept.try_with(|count| {
            *count = if now { *count + 1 } else { count.saturating_sub(1) };
            *count
        }) {
            let _ = self.active.try_set(next);
        }
    }

    pub(super) fn track(self, active: impl Fn() -> bool + 'static) {
        let was = Rc::new(std::cell::Cell::new(false));
        let held = was.clone();
        effect(move || {
            let now = active();
            if held.replace(now) != now {
                self.set(now);
            }
        });
        cleanup(move || {
            if was.replace(false) {
                self.set(false);
            }
        });
    }
}

/// Keeps a row above the rows after it while words in it are quoted. The Quote button and the
/// reply hang out of their own row, and rows are drawn in order, so the next ones would cover them.
/// A stacking order counts among siblings only: each row the words are nested in provides one.
#[derive(Clone, Copy)]
pub(super) struct Raised(Quoting);

impl Raised {
    /// For what is made after it in this scope. Call it before making the row's content.
    pub(super) fn provide() -> Self {
        let raised = Self(Quoting::new());
        if let Some(around) = use_context::<Self>() {
            around.0.track(move || raised.0.active());
        }
        provide_context(raised);
        raised
    }

    pub(super) fn z_index(self) -> i32 {
        i32::from(self.0.active())
    }
}

#[derive(Clone, PartialEq)]
struct Marked {
    /// Collapsed single-line excerpt for `Quote`.
    words: SharedString,
    /// Exact selected text with line breaks and indentation preserved for plugin actions.
    raw: SharedString,
    over: Span,
}

impl Marked {
    fn from_selection(text: &str, over: Span) -> Option<Self> {
        let words = SharedString::from(text.split_whitespace().collect::<Vec<_>>().join(" "));
        if words.is_empty() {
            return None;
        }
        Some(Self { words, raw: SharedString::from(text.to_owned()), over })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Span {
    const REACH: f32 = 12.0;

    fn holds(self, (x, y): (f32, f32)) -> bool {
        (self.left - Self::REACH..=self.right + Self::REACH).contains(&x)
            && (self.top - Self::REACH..=self.bottom + Self::REACH).contains(&y)
    }

    fn quote_at(self, let_go: Option<(f32, f32)>, room: f32, width: f32) -> (f32, f32, bool) {
        let middle = (self.left + self.right) / 2.0;
        let x = let_go.filter(|&at| self.holds(at)).map_or(middle, |(x, _)| x);
        let left = (x - width / 2.0).min(room - width).max(0.0);
        let placed_above = try_os() != Some(Os::Android) && self.top >= QUOTE_HEIGHT + 8.0;
        let top = if placed_above { self.top - QUOTE_HEIGHT - 8.0 } else { self.bottom + 8.0 };
        (left, top, placed_above)
    }
}

#[derive(Clone, PartialEq)]
struct Replying {
    words: SharedString,
    at: (f32, f32),
}

impl Replying {
    fn left(&self, room: f32) -> f32 {
        self.at.0.min(room - REPLY_WIDTH).max(0.0)
    }

    fn bottom(&self, tall: f32) -> f32 {
        tall - self.at.1 - QUOTE_HEIGHT
    }
}

fn build_ios_selection_menu(
    quote: impl Fn() + 'static,
    choices: Vec<crate::ui::PluginActionChoice>,
    run_action: impl Fn(&str) + Clone + 'static,
) -> Option<Vec<MenuItem>> {
    let mut items = vec![MenuItem::new(tr_string("sessions.turn.prose.quote")).on_select(quote)];
    if !choices.is_empty() {
        let sub: Vec<MenuItem> = choices
            .into_iter()
            .map(|choice| {
                let key = choice.key;
                let run_action = run_action.clone();
                MenuItem::new(choice.label.to_string()).on_select(move || run_action(&key))
            })
            .collect();
        items.push(MenuItem::submenu(tr_string("app.plugins_actions.actions"), sub));
    }
    selection_menu(items)
}

pub(super) fn quotable(
    shown: TextViewElement,
    context: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
) -> View {
    let marked = signal(None::<Marked>);
    let settled = signal(true);
    let replying = signal(None::<Replying>);
    let actions_open = signal(false);
    let pinned_for_menu = signal(false);
    let selection_active = stored(false);
    let last_raw = stored(SharedString::default());
    let sel_actions = use_context::<crate::ui::SelectionPluginActions>();
    let sel_items = stored(sel_actions.as_ref().map(|a| Rc::clone(&a.items)));
    let sel_run = stored(sel_actions.as_ref().map(|a| Rc::clone(&a.run)));
    let has_plugin_actions = move || sel_items.with(|f| f.as_ref().is_some_and(|items| !items().is_empty()));
    let quotes = move || marked.with(Option::is_some) || replying.with(Option::is_some) || actions_open.get();
    if let Some(row) = use_context::<Raised>() {
        row.0.track(quotes);
    }
    if let Some(quoting) = use_context::<Quoting>() {
        quoting.track(quotes);
    }
    let typed = signal(String::new());
    let let_go = signal(None::<(f32, f32)>);
    let room = signal((f32::INFINITY, 0.0_f32));
    let selected = move |text: &str, bounds: Option<Bounds<Points>>, dragging: bool| {
        let next = bounds.and_then(|bounds| {
            let (left, top) = (bounds.origin.x.0, bounds.origin.y.0);
            let (right, bottom) = (left + bounds.size.width.0, top + bounds.size.height.0);
            Marked::from_selection(text, Span { left, top, right, bottom })
        });
        match next {
            Some(next) => {
                selection_active.replace(true);
                pinned_for_menu.set(false);
                last_raw.replace(next.raw.clone());
                settled.set(!dragging);
                marked.set(Some(next));
            }
            None => {
                selection_active.replace(false);
                settled.set(true);
                let was = marked.get_untracked();
                spawn(async move {
                    timer(LINGER).await;
                    if !actions_open.get_untracked()
                        && !pinned_for_menu.get_untracked()
                        && marked.get_untracked() == was
                    {
                        marked.set(None);
                    }
                });
            }
        }
    };
    let bar_width = move || if has_plugin_actions() { SELECTION_WITH_ACTIONS_WIDTH } else { QUOTE_WIDTH };
    let at = move || {
        let over = marked.with(|marked| marked.as_ref().map(|marked| marked.over));
        over.map_or((0.0, 0.0, true), |over| over.quote_at(let_go.get(), room.get().0, bar_width()))
    };
    let quote = move || {
        if let Some(marked) = marked.get_untracked() {
            typed.set(String::new());
            let pos = untracked(at);
            replying.set(Some(Replying { words: marked.words, at: (pos.0, pos.1) }));
        }
        marked.set(None);
        pinned_for_menu.set(false);
    };
    let was_actions_open = std::cell::Cell::new(false);
    effect(move || {
        let now = actions_open.get();
        if was_actions_open.replace(now) && !now {
            pinned_for_menu.set(false);
            if !selection_active.get() {
                let was = marked.get_untracked();
                spawn(async move {
                    timer(LINGER).await;
                    if !actions_open.get_untracked()
                        && !pinned_for_menu.get_untracked()
                        && !selection_active.get()
                        && marked.get_untracked() == was
                    {
                        marked.set(None);
                    }
                });
            }
        }
    });
    let open_link = use_context::<OpenLink>();
    let shown = shown
        .links(TextViewLinks::Report)
        .on_link_press(move |event: &TextViewLinkPressEvent| {
            if event.url.starts_with('#') {
                return;
            }
            let words = untracked(&context);
            let context = (!words.is_empty()).then_some(words.as_str());
            let handled = open_link.as_ref().is_some_and(|open| (open.0)(&event.url, context, event.modifiers));
            if !handled {
                drop(open_url(event.url.to_string()));
            }
        })
        .selectable(true);
    let run_selected_action = move |key: &str, on_done: Option<crate::ui::PluginActionDoneFn>| {
        let text = marked.get_untracked().map(|m| m.raw).unwrap_or_else(|| last_raw.get());
        if text.trim().is_empty() {
            if let Some(done) = on_done {
                done(crate::ui::PluginActionOutcome::Failed);
            }
            return;
        }
        let ran = sel_run.with(|f| {
            if let Some(run) = f {
                run(key, text, on_done.clone());
                true
            } else {
                false
            }
        });
        if !ran && let Some(done) = on_done {
            done(crate::ui::PluginActionOutcome::Failed);
        }
    };
    let in_menu = os() == Os::Ios;
    let shown = if in_menu {
        let context_menu = move || {
            let choices = sel_items.with(|f| f.as_ref().map_or_else(Vec::new, |get| get()));
            build_ios_selection_menu(quote, choices, move |key| {
                run_selected_action(key, None);
                marked.set(None);
            })
        };
        view()
            .selectable(true)
            .context_menu(context_menu)
            .on_text_selection_change(move |event: &TextSelectionEvent| {
                selected(&event.text, event.bounds, event.dragging)
            })
            .child(shown)
            .into_element()
    } else {
        shown
            .on_selection_change(move |event: &TextViewSelectionEvent| {
                selected(&event.text, event.bounds, event.dragging)
            })
            .into_element()
    };
    let close = move || {
        replying.set(None);
        typed.set(String::new());
    };
    let keep = move || {
        if let Some(replying) = replying.get_untracked() {
            on_ask(Quote { words: replying.words.to_string(), reply: typed.get_untracked().trim().to_owned() });
        }
        close();
    };
    let offered = move || !in_menu && replying.with(Option::is_none) && marked.with(Option::is_some) && settled.get();
    let ask = when(offered, move || {
        let pick_action: crate::ui::RunPluginActionFn = Rc::new(move |key, on_done| {
            pinned_for_menu.set(false);
            run_selected_action(key, Some(on_done));
        });
        let plugin_btn = when(has_plugin_actions, move || {
            let btn = crate::ui::plugin_actions_button(
                crate::ui::PluginActionsStyle::SelectionPill,
                move || sel_items.with(|f| f.as_ref().map_or_else(Vec::new, |get| get())),
                pick_action.clone(),
                move || if at().2 { Placement::Top } else { Placement::Bottom },
                Align::End,
                Some(actions_open),
                "selection-plugin-actions",
            );
            view()
                .on_mouse_enter(move |_: &MouseEvent| pinned_for_menu.set(true))
                .on_mouse_leave(move |_: &MouseEvent| {
                    if !actions_open.get_untracked() {
                        pinned_for_menu.set(false);
                    }
                })
                .child(btn)
        });
        view()
            .absolute()
            .left(move || px(at().0))
            .top(move || px(at().1))
            .flex_row()
            .items_center()
            .gap(px(SELECTION_BAR_GAP))
            .test_id("selection-action-bar")
            .child(
                nsh_base::button()
                    .w(px(QUOTE_WIDTH))
                    .h(px(QUOTE_HEIGHT))
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .text_color(crate::ui::paint::FOREGROUND)
                    .shadow_lg()
                    .transition_all()
                    .duration(motion::INSTANT)
                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                    .focus_visible(focus_ring)
                    .accessibility_label(|| Some(tr("sessions.turn.prose.quote_a11y")))
                    .on_press(quote)
                    .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Quote, 13.0)))
                    .child(
                        label(Tr("sessions.turn.prose.quote"), Type::Step)
                            .font_weight(FontWeight::MEDIUM)
                            .number_of_lines(1),
                    ),
            )
            .child(plugin_btn)
    });
    let reply = when(
        move || replying.with(Option::is_some),
        move || {
            let shown =
                move || replying.get().map(|replying| (replying.left(room.get().0), replying.bottom(room.get().1)));
            let words = move || {
                replying.with(|replying| replying.as_ref().map(|replying| replying.words.clone()).unwrap_or_default())
            };
            view()
                .absolute()
                .left(move || px(shown().map_or(0.0, |(left, _)| left)))
                .bottom(move || px(shown().map_or(0.0, |(_, bottom)| bottom)))
                .w(px(REPLY_WIDTH))
                .max_w(relative(1.0))
                .child(kept_in_view(reply_card(words, typed, keep, close)))
        },
    );
    view()
        .relative()
        .z_index(move || i32::from(quotes()))
        .on_layout(move |bounds: &Bounds<Points>| room.set((bounds.size.width.0, bounds.size.height.0)))
        .on_mouse_up(move |event: &MouseEvent| let_go.set(Some((event.position.x.0, event.position.y.0))))
        .child(shown)
        .child(ask)
        .child(reply)
}

pub(crate) fn reply_card(
    words: impl Fn() -> SharedString + 'static,
    typed: Signal<String>,
    keep: impl Fn() + Copy + 'static,
    close: impl Fn() + Copy + 'static,
) -> View {
    let field = LineField::named("quote-reply", "sessions.turn.prose.reply_a11y");
    field.focus();
    let covered = use_context::<QuoteCover>();
    let is_covered = move || covered.is_some_and(QuoteCover::get);
    if let Some(covered) = covered {
        let was = std::cell::Cell::new(covered.get_untracked());
        effect(move || {
            let now = covered.get();
            if was.replace(now) != now {
                untracked(|| field.covered(now));
            }
        });
    }
    field.bind_while_focused(move || {
        let takes = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("escape", takes, move |_| {
            if !untracked(is_covered) && !untracked(|| field.is_composing()) {
                close();
            }
        });
    });
    let had_focus = std::cell::Cell::new(false);
    effect(move || {
        let now = field.is_focused();
        if !had_focus.replace(now) || now {
            return;
        }
        spawn(async move {
            timer(LINGER).await;
            if !untracked(|| field.is_focused())
                && !untracked(is_covered)
                && typed.with_untracked(|typed| typed.trim().is_empty())
            {
                close();
            }
        });
    });
    let keep = move || {
        field.sync();
        keep();
    };
    let names = use_context::<ReplyNames>();
    let (written, offers) =
        reply_field(field, typed, || tr_string("sessions.turn.prose.reply_placeholder"), names, keep);
    let send = commit_icon_button(|| Icon::Send, l("sessions.turn.prose.quote_it")).on_press(keep);
    view()
        .w_full()
        .p_2()
        .gap_2()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_lg()
        .child(quoted(words))
        .child(offers)
        .child(view().flex_row().items_end().gap_2().child(written).child(send))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_grows_up_and_right_out_of_the_quote_button_and_stays_inside() {
        let replying = Replying { words: "at 02:14".into(), at: (100.0, 12.0) };
        assert_eq!(replying.left(600.0), 100.0);
        assert_eq!(replying.left(380.0), 380.0 - REPLY_WIDTH, "kept inside on the right");
        assert_eq!(replying.left(200.0), 0.0, "narrower than it, from the left");
        assert_eq!(replying.bottom(300.0), 300.0 - 12.0 - QUOTE_HEIGHT, "its foot where the button's was");
    }

    #[test]
    fn quote_goes_above_where_the_pointer_let_go_or_else_the_middle() {
        let two_lines = Span { left: 0.0, top: 40.0, right: 600.0, bottom: 82.0 };
        let at = |let_go| two_lines.quote_at(let_go, 600.0, QUOTE_WIDTH).0;
        assert_eq!(two_lines.quote_at(None, 600.0, QUOTE_WIDTH).1, 40.0 - QUOTE_HEIGHT - 8.0);
        assert!(two_lines.quote_at(None, 600.0, QUOTE_WIDTH).2);
        assert_eq!(at(Some((180.0, 75.0))), 180.0 - QUOTE_WIDTH / 2.0);
        assert_eq!(at(None), 300.0 - QUOTE_WIDTH / 2.0);
        assert_eq!(at(Some((180.0, 400.0))), 300.0 - QUOTE_WIDTH / 2.0, "a press elsewhere");
        assert_eq!(at(Some((10.0, 60.0))), 0.0, "kept inside on the left");
        assert_eq!(at(Some((595.0, 60.0))), 600.0 - QUOTE_WIDTH, "kept inside on the right");
        assert_eq!(two_lines.quote_at(Some((40.0, 60.0)), 50.0, QUOTE_WIDTH).0, 0.0, "narrower than it, from the left");

        // With the actions menu button beside Quote, the bar clamps using the wider width and
        // never overlaps the selection span vertically.
        let phone_width = 358.0;
        let top_span = Span { left: 0.0, top: 12.0, right: phone_width, bottom: 54.0 };
        let (left, top, above) = top_span.quote_at(Some((350.0, 30.0)), phone_width, SELECTION_WITH_ACTIONS_WIDTH);
        assert!(!above, "falls below when not enough space above");
        assert!(top >= top_span.bottom + 8.0, "placed strictly below selection: {top} vs {}", top_span.bottom);
        assert_eq!(left, phone_width - SELECTION_WITH_ACTIONS_WIDTH, "kept inside right phone edge");
    }

    struct Knows;

    impl crate::ui::Mentions for Knows {
        fn computers(&self) -> Vec<SharedString> {
            Vec::new()
        }

        fn named(&self, id: &str, _: Option<&str>) -> Option<crate::ui::Named> {
            (id == "w-7646zm").then(|| crate::ui::Named {
                title: "Schedules function use cases, and what wakes an existing lead".into(),
                folders: Vec::new(),
                state: icebow_proto::SessionState::Done,
                on: None,
            })
        }

        fn open(&self, _: &str, _: Option<&str>) {}

        fn opens_files(&self) -> bool {
            false
        }

        fn open_file(&self, _: &str) {}
    }

    #[component]
    fn ReplyBench() -> impl IntoElement {
        provide_context(ReplyNames {
            naming: Rc::new(Knows),
            offers: Rc::new(|asked, _| match asked {
                crate::ui::Asked::Session(token) if "w-7646zm".starts_with(token.as_str()) => {
                    vec![crate::ui::SessionOffer {
                        key: "here w-7646zm".into(),
                        id: "w-7646zm".into(),
                        on: None,
                        under: "Schedules".into(),
                    }]
                }
                _ => Vec::new(),
            }),
        });
        let (typed, kept, open) = (signal(String::new()), signal(String::new()), signal(true));
        let keep = move || {
            kept.set(typed.get_untracked());
            open.set(false);
        };
        let card = when(
            move || open.get(),
            move || {
                let card = reply_card(|| "let schedules wake a lead".into(), typed, keep, move || open.set(false));
                view().w(px(REPLY_WIDTH)).test_id("reply-card").child(card)
            },
        );
        view().w_full().p_4().child(card).child(text(move || format!("kept:{}", kept.get())))
    }

    #[test]
    fn a_software_return_picks_the_session_offered_and_then_keeps_the_reply() {
        use nsh_engine::{EngineConfig, Points, Root, Size};

        let mut config = EngineConfig::new(Root::of::<ReplyBench>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(700.0));
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("id:quote-reply").unwrap();

        app.type_text("id:quote-reply", "See w-76").unwrap();
        app.wait_for("label:Point at w-7646zm").unwrap();
        app.type_text("id:quote-reply", "\n").unwrap();
        let chip = "label:/^Session w-7646zm: /";
        app.wait_for(chip).unwrap();
        app.wait_for("text:kept:").unwrap();
        let across = |app: &nsh_testing::Headless, at: &str| {
            let bounds = app.screen().layout(at).unwrap().expect(at).bounds;
            (bounds.origin.x.0, bounds.origin.x.0 + bounds.size.width.0)
        };
        let ((left, right), (from, to)) = (across(&app, "id:reply-card"), across(&app, chip));
        assert!(from >= left && to <= right, "a long title is cut inside the card: {from}..{to} in {left}..{right}");

        app.type_text("id:quote-reply", "\n").unwrap();
        app.wait_for("text:/^kept:See w-7646zm ?$/").unwrap();
    }

    #[test]
    fn a_software_return_keeps_the_reply_after_a_hardware_one_picked_the_session() {
        use nsh_engine::{EngineConfig, Points, Root, Size};

        let mut config = EngineConfig::new(Root::of::<ReplyBench>());
        config.environment.os = Os::Android;
        config.viewport = Size::new(Points(390.0), Points(700.0));
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("id:quote-reply").unwrap();

        app.type_text("id:quote-reply", "See w-76").unwrap();
        app.wait_for("label:Point at w-7646zm").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("label:/^Session w-7646zm: /").unwrap();
        app.wait_for("text:kept:").unwrap();

        app.type_text("id:quote-reply", "\n").unwrap();
        app.wait_for("text:/^kept:See w-7646zm ?$/").unwrap();
    }

    #[test]
    fn on_a_phone_the_sessions_offered_are_part_of_the_reply_card() {
        use nsh_engine::{EngineConfig, Points, Root, Size};

        let mut config = EngineConfig::new(Root::of::<ReplyBench>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(700.0));
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("id:quote-reply").unwrap();
        app.type_text("id:quote-reply", "See w-76").unwrap();
        app.wait_for("label:Point at w-7646zm").unwrap();

        let across = |at: &str| {
            let bounds = app.screen().layout(at).unwrap().expect(at).bounds;
            (bounds.origin.x.0, bounds.origin.x.0 + bounds.size.width.0)
        };
        let ((left, right), offer) = (across("id:reply-card"), across("label:Point at w-7646zm"));
        // The card's border and padding, and no floating surface of the offers' own inside them.
        assert_eq!(offer, (left + 9.0, right - 9.0));
    }

    #[test]
    fn every_row_around_quoted_words_is_raised_until_they_are_let_go() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let marked = signal(false);
        let (_scope, (outer, inner)) = nsh_core::element::create_root(|| {
            let outer = Raised::provide();
            let inner = Raised::provide();
            inner.0.track(move || marked.get());
            (outer, inner)
        });
        assert_eq!((outer.z_index(), inner.z_index()), (0, 0));
        marked.set(true);
        assert_eq!((outer.z_index(), inner.z_index()), (1, 1));
        marked.set(false);
        assert_eq!((outer.z_index(), inner.z_index()), (0, 0));
    }

    #[test]
    fn quoting_stays_active_across_passages_and_clears_when_done() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let quoting = Quoting::new();
        assert!(!quoting.active());

        let first = signal(false);
        let second = signal(false);
        quoting.track(move || first.get());
        quoting.track(move || second.get());
        assert!(!quoting.active());

        first.set(true);
        assert!(quoting.active());
        second.set(true);
        assert!(quoting.active());
        first.set(false);
        assert!(quoting.active(), "still active while another passage is being quoted");
        second.set(false);
        assert!(!quoting.active());
    }

    #[test]
    fn code_line_numbers_count_lines_without_trailing_blank_line() {
        assert_eq!(code_line_numbers(""), "1");
        assert_eq!(code_line_numbers("git status"), "1");
        assert_eq!(code_line_numbers("fn a() {}\nfn b() {}"), "1\n2");
        assert_eq!(code_line_numbers("fn a() {}\nfn b() {}\n"), "1\n2");
        assert_eq!(code_line_numbers("a\n\nc"), "1\n2\n3");
    }

    #[test]
    fn multiline_selection_preserves_line_breaks_for_actions_while_quote_collapses_spaces() -> Result<(), String> {
        use nsh_core::element::desktop::popup_menu;
        use nsh_engine::{EngineConfig, Points, Root, Size};

        let span = Span { left: 0.0, top: 20.0, right: 240.0, bottom: 96.0 };
        assert!(Marked::from_selection("  \n\t  ", span).is_none());

        const MULTILINE: &str = "    fn main() {\n        println!(\"hi\");\n    }\n\nSecond paragraph.";
        let marked = Marked::from_selection(MULTILINE, span).expect("non-empty selection");
        assert_eq!(marked.raw, MULTILINE, "plugin actions receive exact line breaks and indentation");
        assert_eq!(
            marked.words, "fn main() { println!(\"hi\"); } Second paragraph.",
            "Quote keeps single-line collapsed words"
        );

        #[component]
        fn SelectionMenuBench() -> impl IntoElement {
            let span = Span { left: 0.0, top: 20.0, right: 240.0, bottom: 96.0 };
            let marked = Marked::from_selection(MULTILINE, span).unwrap();
            let quoted = signal(String::new());
            let acted = signal(String::new());
            let words_for_quote = marked.words.clone();
            let raw_for_action = marked.raw.clone();
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let words_for_quote = words_for_quote.clone();
                let raw_for_action = raw_for_action.clone();
                view()
                    .size_full()
                    .p_4()
                    .gap_2()
                    .child(
                        view()
                            .test_id("prose-target")
                            .w(px(200.0))
                            .h(px(40.0))
                            .on_context_menu(move |_: &ContextMenuEvent| {
                                let words = words_for_quote.clone();
                                let raw = raw_for_action.clone();
                                let choices = vec![crate::ui::PluginActionChoice {
                                    key: "helper:explain".into(),
                                    label: "Explain this".into(),
                                    icon: Icon::Sparkles,
                                    symbol: "sparkles",
                                }];
                                if let Some(items) = build_ios_selection_menu(
                                    move || quoted.set(words.to_string()),
                                    choices,
                                    move |key| acted.set(format!("{key}|{raw}")),
                                ) {
                                    drop(popup_menu(items));
                                }
                            })
                            .child(text("Target")),
                    )
                    .child(text(move || format!("quoted:{}", quoted.get())))
                    .child(text(move || format!("acted:{}", acted.get())))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<SelectionMenuBench>());
        cfg.environment.os = Os::MacOs;
        cfg.viewport = Size::new(Points(640.0), Points(480.0));
        let mut app = nsh_testing::Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:prose-target")?;

        app.right_click("id:prose-target")?;
        let labels: Vec<String> = app.menu().unwrap_or_default().into_iter().map(|e| e.label).collect();
        assert!(labels.iter().any(|l| l == "Quote"), "{labels:?}");
        assert!(labels.iter().any(|l| l == "Actions > Explain this"), "{labels:?}");
        app.choose_menu_item("Actions > Explain this")?;
        app.wait_for(&format!("text:acted:helper:explain|{MULTILINE}"))?;

        app.right_click("id:prose-target")?;
        app.choose_menu_item("Quote")?;
        app.wait_for("text:quoted:fn main() { println!(\"hi\"); } Second paragraph.")?;
        Ok(())
    }
}
