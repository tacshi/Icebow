//! The blocks of a plugin's card, drawn from their data: lists, tables, and the fields the person
//! fills in before pressing one of the card's actions.

use crate::ui::room;
use std::{mem::discriminant, rc::Rc};

use icebow_proto::{PluginCardAction, PluginCardBlock, PluginCardColumn, PluginCardListItem, PluginCardTone};
use nsh_base::{input, table, table_body, table_cell, table_head, table_header, table_row, theme};
use nsh_core::prelude::*;
use serde_json::Value;

use crate::{
    keybindings::{Keybindings, NavHandlers, NavMode, NavPriority},
    timeline::{CardInputs, PluginCardData},
    ui::{
        settings::{
            choices::{Pick, PickStyle, pick},
            rows::toggle,
        },
        text::{STRONG, Type, label},
        tokens::{self, Ink},
        widgets::dictation::{Heard, held_mic},
    },
    voice,
};

pub(super) fn tone_dot_color(tone: PluginCardTone) -> AdaptiveColor {
    match tone {
        PluginCardTone::Neutral | PluginCardTone::Unknown => theme().muted_foreground,
        PluginCardTone::Info => tokens::ink(Ink::Live),
        PluginCardTone::Success => tokens::ink(Ink::Success),
        PluginCardTone::Warning => tokens::ink(Ink::Attention),
        PluginCardTone::Danger => theme().destructive,
    }
}

/// The values of a session's card fields, as whoever keeps the session remembers them. Provided
/// over the conversation, they outlast its views; without it, they last as long as the card.
#[derive(Clone, Copy)]
pub struct KeptInputs {
    inputs: Memo<Signal<CardInputs>>,
    keep: Stored<Rc<dyn Fn()>>,
}

impl KeptInputs {
    /// `keep` is called after each change the person makes.
    pub fn new(resolve: impl Fn() -> Signal<CardInputs> + 'static, keep: impl Fn() + 'static) -> Self {
        Self { inputs: computed(resolve), keep: stored(Rc::new(keep)) }
    }

    fn local() -> Self {
        let inputs = signal(CardInputs::default());
        Self::new(move || inputs, || {})
    }
}

/// The fields of one card: what the plugin posted, under what the person has put in since.
#[derive(Clone, Copy)]
pub(super) struct CardForm<S> {
    shown: S,
    inputs: KeptInputs,
    /// The block a remote's highlight is on.
    cursor: Signal<Option<usize>>,
    /// The text field asked to take the keyboard.
    typing: Signal<Option<usize>>,
}

impl<S: Fn() -> PluginCardData + Copy + 'static> CardForm<S> {
    pub(super) fn new(shown: S) -> Self {
        let inputs = use_context::<KeptInputs>().unwrap_or_else(KeptInputs::local);
        Self { shown, inputs, cursor: signal(None), typing: signal(None) }
    }

    fn typed(self, id: &str) -> Option<Value> {
        let card = (self.shown)();
        self.inputs.inputs.get().with(|inputs| inputs.typed(&card.plugin, &card.card_id, id))
    }

    fn fill(self, id: &str, value: Value) {
        let card = untracked(self.shown);
        self.inputs.inputs.get_untracked().update(|inputs| inputs.fill(&card.plugin, &card.card_id, id, value));
        self.inputs.keep.with(|keep| keep());
    }

    fn value(self, block: &PluginCardBlock) -> Value {
        block.field_value(block.field_id().and_then(|id| self.typed(id))).unwrap_or_default()
    }

    fn missing(self, block: &PluginCardBlock) -> bool {
        block.is_missing(block.field_id().and_then(|id| self.typed(id)))
    }

    /// Whether `action` is the one that submits the card and a required field is still blank. The
    /// card's other actions never wait.
    pub(super) fn waits(self, action: &PluginCardAction) -> bool {
        let card = (self.shown)();
        let submits = icebow_proto::submitting_action(&card.actions);
        submits.is_some_and(|submits| submits.id == action.id) && card.blocks.iter().any(|block| self.missing(block))
    }

    pub(super) fn payload(self) -> Value {
        let card = (self.shown)();
        icebow_proto::card_payload(&card.blocks, |id| self.typed(id))
    }

    /// The field under the remote's highlight.
    fn highlighted(self) -> Option<(usize, PluginCardBlock)> {
        let at = self.cursor.get_untracked()?;
        let block = untracked(self.shown).blocks.get(at).cloned()?;
        block.field_id().is_some().then_some((at, block))
    }

    /// Moves the highlight to the next field down or up. `false` past the last one, so that the
    /// press goes on to scroll.
    fn step(self, down: bool) -> bool {
        let blocks = untracked(self.shown).blocks;
        let mut fields = blocks.iter().enumerate().filter(|(_, block)| block.field_id().is_some()).map(|(at, _)| at);
        let next = match (self.cursor.get_untracked(), down) {
            (None, true) => fields.next(),
            (None, false) => fields.next_back(),
            (Some(now), true) => fields.find(|&at| at > now),
            (Some(now), false) => fields.rfind(|&at| at < now),
        };
        next.inspect(|&at| self.cursor.set(Some(at))).is_some()
    }

    /// Turns the highlighted select or toggle one way, or with `None` to its next state.
    fn turn(self, forward: Option<bool>) -> bool {
        let Some((_, block)) = self.highlighted() else {
            return false;
        };
        let current = untracked(|| self.value(&block));
        let forward = forward.unwrap_or_else(|| !current.as_bool().unwrap_or_default());
        let Some((id, next)) = block.field_id().zip(block.turned(&current, forward)) else {
            return false;
        };
        self.fill(id, next);
        true
    }

    /// OK on the highlighted field: a text field takes the keyboard, the others change.
    fn activate(self) -> bool {
        match self.highlighted() {
            Some((at, PluginCardBlock::TextField { .. })) => {
                self.typing.set(Some(at));
                true
            }
            _ => self.turn(None),
        }
    }

    /// Where dictation goes: after what the highlighted text field already holds.
    fn dictated(self) -> Option<Heard> {
        let Some((_, block @ PluginCardBlock::TextField { .. })) = self.highlighted() else {
            return None;
        };
        let id = block.field_id()?.to_owned();
        let before = untracked(|| self.value(&block)).as_str().unwrap_or_default().to_owned();
        Some(Box::new(move |spoken: &str| self.fill(&id, Value::from(voice::merge_dictation(&before, spoken)))))
    }

    /// Lets a remote fill the card in while it is the active one: up and down pick a field, left,
    /// right and OK change it, the mic dictates into a text field, and holding OK submits.
    pub(super) fn reach_by_remote(
        self,
        kb: Keybindings,
        active: impl Fn() -> bool + Copy + 'static,
        submit: impl Fn() -> bool + 'static,
    ) {
        effect(move || {
            if !active() {
                self.cursor.set(None);
            }
        });
        let fields = move || (self.shown)().blocks.iter().any(|block| block.field_id().is_some());
        let (mic_press, mic_release, _) = held_mic(kb, move || self.dictated());
        kb.nav().register_nav(
            NavPriority::Surface,
            move || active() && fields() && kb.nav().mode() == NavMode::Session,
            NavHandlers {
                up: Some(Rc::new(move || self.step(false))),
                down: Some(Rc::new(move || self.step(true))),
                left: Some(Rc::new(move || self.turn(Some(false)))),
                right: Some(Rc::new(move || self.turn(Some(true)))),
                ok: Some(Rc::new(move || self.activate())),
                hold_ok: Some(Rc::new(submit)),
                back: Some(Rc::new(move || {
                    let lit = self.cursor.get_untracked().is_some();
                    self.cursor.set(None);
                    lit
                })),
                mic_press: Some(mic_press),
                mic_release: Some(mic_release),
                ..NavHandlers::default()
            },
        );
    }

    /// A field's row, lit while the remote's highlight is on it.
    fn lit(self, block: ReadSignal<(usize, PluginCardBlock)>, row: View) -> View {
        row.mx(px(-6.0))
            .px_1p5()
            .py_0p5()
            .rounded(crate::ui::paint::CORNER_MD)
            .style_when(move || self.cursor.get() == Some(block.get().0), |s| s.bg(crate::ui::paint::SELECTION))
    }

    pub(super) fn blocks(self) -> impl IntoElement {
        let shown = self.shown;
        when(
            move || !shown().blocks.is_empty(),
            move || {
                view().gap_2p5().child(each(
                    move || shown().blocks.into_iter().enumerate().collect::<Vec<_>>(),
                    // A block keeps its view, and a field the keyboard, while it is the same kind in
                    // the same place.
                    |(at, block): &(usize, PluginCardBlock)| {
                        (*at, discriminant(block), block.field_id().map(str::to_owned))
                    },
                    move |block: ReadSignal<(usize, PluginCardBlock)>, _| self.block(block),
                ))
            },
        )
    }

    fn block(self, block: ReadSignal<(usize, PluginCardBlock)>) -> AnyElement {
        match block.get_untracked().1 {
            PluginCardBlock::List { .. } => dynamic(move || match block.get().1 {
                PluginCardBlock::List { items } => list_block(items),
                _ => view(),
            })
            .into_element(),
            PluginCardBlock::Table { .. } => dynamic(move || match block.get().1 {
                PluginCardBlock::Table { columns, rows } => table_block(columns, rows),
                _ => view(),
            })
            .into_element(),
            PluginCardBlock::TextField { .. } => self.lit(block, self.text_field(block)).into_element(),
            PluginCardBlock::SelectField { .. } => self.lit(block, self.select_field(block)).into_element(),
            PluginCardBlock::Toggle { .. } => self.lit(block, self.toggle_field(block)).into_element(),
            PluginCardBlock::Unknown => view().into_element(),
        }
    }

    fn text_field(self, block: ReadSignal<(usize, PluginCardBlock)>) -> View {
        let (id, multiline) = match block.get_untracked().1 {
            PluginCardBlock::TextField { id, multiline, .. } => (stored(id), multiline),
            _ => return view(),
        };
        let name = move || field_label(&block.get().1);
        let placeholder = match block.get_untracked().1 {
            PluginCardBlock::TextField { placeholder, .. } => placeholder,
            _ => String::new(),
        };
        let height = if room::fingers() { room::touch_target() } else { 32.0 };
        let at = element_ref();
        effect(move || {
            if self.typing.get() == Some(block.get().0) {
                at.focus();
                self.typing.set(None);
            }
        });
        let field = input()
            .element_ref(&at)
            .multiline(multiline)
            .value(move || self.value(&block.get().1).as_str().unwrap_or_default().to_owned())
            .on_change(move |text: &str| self.fill(&id.get(), Value::from(text)))
            .placeholder(placeholder)
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label(name())
            .min_h(px(if multiline { 60.0 } else { height }))
            .max_h(px(160.0))
            .px_3()
            .py_1p5()
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::BACKGROUND)
            .text_size(px(if room::fingers() { 16.0 } else { 14.0 }));
        let required = when(
            move || self.missing(&block.get().1),
            || label(crate::i18n::Tr("common.required"), Type::Micro).text_color(crate::ui::paint::MUTED_FG),
        );
        view()
            .gap_1()
            .child(view().flex_row().items_center().gap_2().child(field_name(name).flex_1()).child(required))
            .child(field)
    }

    fn select_field(self, block: ReadSignal<(usize, PluginCardBlock)>) -> View {
        let id = stored(block.get_untracked().1.field_id().unwrap_or_default().to_owned());
        let name = move || field_label(&block.get().1);
        let options = move || match block.get().1 {
            PluginCardBlock::SelectField { options, .. } => options
                .into_iter()
                .map(|option| Pick {
                    key: option.value.into(),
                    name: option.label.into(),
                    about: SharedString::default(),
                })
                .collect(),
            _ => Vec::new(),
        };
        let chosen = move || SharedString::from(self.value(&block.get().1).as_str().unwrap_or_default().to_owned());
        let choose = move |key: &SharedString| self.fill(&id.get(), Value::from(key.to_string()));
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .child(field_name(name).flex_1().min_w(px(0.0)))
            .child(pick(PickStyle::Standard, name, options, chosen, || false, choose))
    }

    fn toggle_field(self, block: ReadSignal<(usize, PluginCardBlock)>) -> View {
        let id = stored(block.get_untracked().1.field_id().unwrap_or_default().to_owned());
        let name = computed(move || field_label(&block.get().1));
        let on = move || self.value(&block.get().1).as_bool().unwrap_or_default();
        let change = move |next: bool| self.fill(&id.get(), Value::Bool(next));
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .min_h(px(if room::fingers() { room::touch_target() } else { 0.0 }))
            .child(field_name(move || name.get()).flex_1().min_w(px(0.0)))
            .child(dynamic(move || toggle(name.get(), on, change).into_element()))
    }
}

fn field_label(block: &PluginCardBlock) -> SharedString {
    match block {
        PluginCardBlock::TextField { label, .. }
        | PluginCardBlock::SelectField { label, .. }
        | PluginCardBlock::Toggle { label, .. } => label.clone().into(),
        PluginCardBlock::List { .. } | PluginCardBlock::Table { .. } | PluginCardBlock::Unknown => {
            SharedString::default()
        }
    }
}

fn field_name(says: impl Fn() -> SharedString + 'static) -> Text {
    label(says, Type::Step).text_pretty()
}

fn list_block(items: Vec<PluginCardListItem>) -> View {
    let rows = items.into_iter().enumerate().map(|(at, item)| {
        let tone = item.tone;
        let dot = (!matches!(tone, PluginCardTone::Neutral | PluginCardTone::Unknown))
            .then(|| view().size(px(6.0)).rounded_full().flex_shrink_0().bg(move || tone_dot_color(tone)));
        let subtitle = (!item.subtitle.is_empty()).then(|| {
            label(SharedString::from(item.subtitle), Type::Micro).text_pretty().text_color(crate::ui::paint::MUTED_FG)
        });
        let detail = (!item.detail.is_empty()).then(|| {
            label(SharedString::from(item.detail), Type::Meta)
                .flex_shrink_0()
                .max_w(px(140.0))
                .number_of_lines(1)
                .text_color(crate::ui::paint::MUTED_FG)
        });
        let words = view()
            .flex_1()
            .min_w(px(0.0))
            .gap_0p5()
            .child(label(SharedString::from(item.title), Type::Step).text_pretty())
            .child(subtitle);
        let row = view().flex_row().items_center().gap_2p5().py_1p5().child(dot).child(words).child(detail);
        if at == 0 { row } else { row.border_t_1().border_color(crate::ui::paint::BORDER) }
    });
    view().children(rows.collect::<Vec<_>>())
}

/// How wide a column is: enough for its longest cell, within what a phone can scroll past.
fn column_width(at: usize, column: &PluginCardColumn, rows: &[Vec<String>]) -> f32 {
    let cells = rows.iter().filter_map(|row| row.get(at));
    let longest = cells.chain([&column.label]).map(|text| text.chars().count()).max().unwrap_or_default();
    (longest as f32 * 7.5 + 20.0).clamp(56.0, 240.0)
}

fn table_block(columns: Vec<PluginCardColumn>, rows: Vec<Vec<String>>) -> View {
    let widths: Vec<(f32, bool)> =
        columns.iter().enumerate().map(|(at, column)| (column_width(at, column, &rows), column.numeric)).collect();
    let heads = columns.into_iter().zip(&widths).map(|(column, &(width, numeric))| {
        let says = label(SharedString::from(column.label), Type::Meta)
            .font_weight(STRONG)
            .text_color(crate::ui::paint::MUTED_FG);
        let cell = table_head().w(px(width)).flex_shrink_0().px_2().py_1().child(says);
        if numeric { cell.items_end() } else { cell }
    });
    let heads = table_row().border_b_1().border_color(crate::ui::paint::BORDER).children(heads.collect::<Vec<_>>());
    let body = rows.into_iter().map(|row| {
        let cells = row.into_iter().zip(&widths).map(|(text, &(width, numeric))| {
            let says = label(SharedString::from(text), Type::Step).text_pretty();
            let cell = table_cell().w(px(width)).flex_shrink_0().px_2().py_1().child(says);
            if numeric { cell.items_end() } else { cell }
        });
        table_row().children(cells.collect::<Vec<_>>())
    });
    let drawn = table()
        .accessibility_label(|| Some(crate::i18n::tr("sessions.turn.table")))
        .child(table_header().child(heads))
        .child(table_body().children(body.collect::<Vec<_>>()));
    view().child(scroll().horizontal().label(crate::i18n::Tr("sessions.turn.table")).child(drawn))
}
