use crate::ui::room;
use std::{rc::Rc, time::Duration};

use icebow_proto::Quote;
use nsh_base::{
    ButtonElement, TextViewElement, TextViewLinkPressEvent, TextViewLinks, TextViewSelectionEvent, TextViewStyles,
    button as base_button, input, text_view,
    text_view::{Block as TextBlock, CodeBlock, Document},
    theme,
};
use nsh_core::{
    element::{Style, StyleRefinement, desktop::MenuItem},
    keymap::Modifiers,
    platform::Os,
    prelude::*,
};

use crate::{
    i18n::{Tr, l, tr, tr_string},
    ui::{
        button::{LINE_BUTTON, commit_icon_button, focus_ring},
        icons::{Icon, icon, icon_of},
        layout::kept_in_view,
        motion,
        text::{Type, label, quoted},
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
    words: SharedString,
    over: Span,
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

    fn quote_at(self, let_go: Option<(f32, f32)>, room: f32) -> (f32, f32) {
        let middle = (self.left + self.right) / 2.0;
        let x = let_go.filter(|&at| self.holds(at)).map_or(middle, |(x, _)| x);
        let left = (x - QUOTE_WIDTH / 2.0).min(room - QUOTE_WIDTH).max(0.0);
        let top = if try_os() == Some(Os::Android) || self.top < QUOTE_HEIGHT + 8.0 {
            self.bottom + 8.0
        } else {
            self.top - QUOTE_HEIGHT - 8.0
        };
        (left, top)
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

pub(super) fn quotable(
    shown: TextViewElement,
    context: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
) -> View {
    let marked = signal(None::<Marked>);
    let settled = signal(true);
    let replying = signal(None::<Replying>);
    let quotes = move || marked.with(Option::is_some) || replying.with(Option::is_some);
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
        let words = SharedString::from(text.split_whitespace().collect::<Vec<_>>().join(" "));
        match bounds {
            Some(bounds) if !words.is_empty() => {
                let (left, top) = (bounds.origin.x.0, bounds.origin.y.0);
                let (right, bottom) = (left + bounds.size.width.0, top + bounds.size.height.0);
                settled.set(!dragging);
                marked.set(Some(Marked { words, over: Span { left, top, right, bottom } }));
            }
            _ => {
                settled.set(true);
                let was = marked.get_untracked();
                spawn(async move {
                    timer(LINGER).await;
                    if marked.get_untracked() == was {
                        marked.set(None);
                    }
                });
            }
        }
    };
    let at = move || {
        let over = marked.with(|marked| marked.as_ref().map(|marked| marked.over));
        over.map_or((0.0, 0.0), |over| over.quote_at(let_go.get(), room.get().0))
    };
    let quote = move || {
        if let Some(marked) = marked.get_untracked() {
            typed.set(String::new());
            replying.set(Some(Replying { words: marked.words, at: untracked(at) }));
        }
        marked.set(None);
    };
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
    let in_menu = os() == Os::Ios;
    let shown = if in_menu {
        view()
            .selectable(true)
            .selection_menu(vec![MenuItem::new(tr_string("sessions.turn.prose.quote")).on_select(quote)])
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
        view().absolute().left(move || px(at().0)).top(move || px(at().1)).child(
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
    let field_ref = element_ref();
    let focused = signal(true);
    let returns = Rc::new(std::cell::Cell::new(false));
    let covered = use_context::<QuoteCover>();
    let is_covered = move || covered.is_some_and(QuoteCover::get);
    if let Some(covered) = covered {
        let was = std::cell::Cell::new(covered.get_untracked());
        let returns = returns.clone();
        effect(move || {
            let now = covered.get();
            if was.replace(now) == now {
                return;
            }
            if now {
                let had = focused.get_untracked();
                returns.set(had);
                if had {
                    field_ref.blur();
                }
            } else if returns.replace(false) {
                field_ref.focus();
            }
        });
    }
    let field = input()
        .element_ref(&field_ref)
        .value(move || typed.get())
        .on_change(move |text: &str| typed.set(text.to_owned()))
        .on_submit(move |_: &str| keep())
        .on_key_press(move |key: &str| {
            if key == "Escape" && !untracked(is_covered) {
                close();
            }
        })
        .on_focus(move || focused.set(true))
        .on_blur(move || {
            focused.set(false);
            spawn(async move {
                timer(LINGER).await;
                if !focused.get_untracked()
                    && !untracked(is_covered)
                    && typed.with_untracked(|typed| typed.trim().is_empty())
                {
                    close();
                }
            });
        })
        .auto_focus(true)
        .placeholder(Tr("sessions.turn.prose.reply_placeholder"))
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(Tr("sessions.turn.prose.reply_a11y"))
        .flex_1()
        .min_w(px(0.0))
        .h(px(LINE_BUTTON))
        .px_0p5()
        .text_size(px(if room::fingers() { 16.0 } else { 14.0 }));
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
        .child(view().flex_row().items_center().gap_2().pl_0p5().child(field).child(send))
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
        let at = |let_go| two_lines.quote_at(let_go, 600.0).0;
        assert_eq!(two_lines.quote_at(None, 600.0).1, 40.0 - QUOTE_HEIGHT - 8.0);
        assert_eq!(at(Some((180.0, 75.0))), 180.0 - QUOTE_WIDTH / 2.0);
        assert_eq!(at(None), 300.0 - QUOTE_WIDTH / 2.0);
        assert_eq!(at(Some((180.0, 400.0))), 300.0 - QUOTE_WIDTH / 2.0, "a press elsewhere");
        assert_eq!(at(Some((10.0, 60.0))), 0.0, "kept inside on the left");
        assert_eq!(at(Some((595.0, 60.0))), 600.0 - QUOTE_WIDTH, "kept inside on the right");
        assert_eq!(two_lines.quote_at(Some((40.0, 60.0)), 50.0).0, 0.0, "narrower than it, from the left");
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
}
