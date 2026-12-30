//! A computer's agents in Settings and in Welcome:
//! - [`agent_list`]: a row each that opens on its settings, one at a time (Welcome).
//! - [`agent_split`]: a rail of agents beside the chosen one's header and settings, or a strip of
//!   them above it on a narrow window (Settings → Agents).

use crate::i18n::tr_string;
use crate::i18n::{Tr, tr, tr_args_string};
use crate::ui::room;
use icebow_proto::AgentQuota;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    button::{NavFocusable, Size, Variant, button, focus_ring, glyph_tile, hint_on},
    icons::{Icon, icon, icon_of},
    motion,
    settings::rows::{pill, row_button, toggle},
    text::{STRONG, Type, label, mono},
    tokens::TILE,
    widgets::quota::{glance_text_for, quota_glance_for},
};

/// One agent in the list of a computer's agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub key: SharedString,
    pub glyph: Icon,
    pub name: SharedString,
    pub version: SharedString,
    /// Where it comes from, or what is happening to it.
    pub says: SharedString,
    /// New sessions start with it.
    pub usual: bool,
    /// Turned off in Icebow.
    pub disabled: bool,
    /// It can be turned on and off in Icebow: an installed agent Icebow knows.
    pub toggleable: bool,
    pub act: SharedString,
    /// Remaining quota snapshot, when known.
    pub quota: Option<AgentQuota>,
    /// The model it runs, as it names it, to read the quota of that model's pool; empty when not known.
    pub model: SharedString,
}

impl AgentRow {
    fn glance(&self) -> Option<View> {
        self.quota.as_ref().map(|quota| quota_glance_for(quota, &self.model))
    }

    /// What a screen reader says for its row, ending in what pressing it does (`state`).
    fn spoken(&self, state: &str) -> SharedString {
        let mut said: Vec<String> = [&self.name, &self.version, &self.says]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(|s| s.to_string())
            .collect();
        if let Some(quota) = &self.quota {
            let left = glance_text_for(quota, &self.model);
            said.push(if left.ends_with('%') {
                tr_args_string("app.widgets_agents.left_quota_left", &[("left", &left)])
            } else {
                tr_args_string("app.agents.quota", &[("left", &left)])
            });
        }
        let usual = if self.usual { tr_string("app.widgets_agents.new_sessions_start_with_it") } else { String::new() };
        SharedString::from(format!("{}{usual}. {state}", said.join(", ").trim_end_matches('.')))
    }
}

/// The product behind an agent that goes by its command, for someone who does not know the command.
pub fn product_name(agent: &str) -> Option<&'static str> {
    (agent == "agy").then_some("Google Antigravity CLI")
}

/// What is said under the name of `agent`: the product it is, when its name does not say, then `says`.
pub fn introduced(agent: &str, says: SharedString) -> SharedString {
    match product_name(agent) {
        Some(product) if says.is_empty() => product.into(),
        Some(product) => format!("{product} \u{b7} {says}").into(),
        None => says,
    }
}

/// Its name, version, and marks: Default for the one new sessions start with, Off when turned off.
fn named(agent: impl Fn() -> AgentRow + Copy + 'static, size: Type) -> View {
    let name = move || agent().name;
    let version = move || agent().version;
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .child(
            label(name, size)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(relative(1.0)),
        )
        .child(when(
            move || !agent().version.is_empty(),
            move || {
                mono(version, Type::Micro)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .max_w(relative(1.0))
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ))
        .child(when(move || agent().usual, || pill(Tr("common.default"), false)))
        .child(when(move || agent().disabled, || pill(Tr("common.off"), true)))
}

/// A computer's agents, a row each: its name and version, where it comes from, what it waits to
/// have done, and a mark on the one new sessions start with. A row opens on what `body` holds for
/// it, one at a time, the one new sessions start with at first.
pub fn agent_list<B: IntoElement + 'static>(
    all: impl Fn() -> Vec<AgentRow> + Copy + 'static,
    on_act: impl Fn(&SharedString) + Copy + 'static,
    body: impl Fn(SharedString) -> B + Copy + 'static,
) -> View {
    let open = signal(untracked(|| all().into_iter().find(|agent| agent.usual).map(|agent| agent.key)));
    let row = move |agent: ReadSignal<AgentRow>, at: ReadSignal<usize>| {
        let key = stored(agent.with_untracked(|agent| agent.key.clone()));
        let opened = computed(move || open.with(|open| open.as_ref() == Some(&key.get())));
        let row = move || agent.get();
        let glance = move || {
            dynamic(move || {
                let current = agent.get();
                untracked(|| current.glance())
            })
        };
        let words = view()
            .flex_1()
            .min_w(px(0.0))
            .gap_0p5()
            .child(named(row, Type::Body))
            .child(when(
                move || !row().says.is_empty(),
                move || label(move || row().says, Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG),
            ))
            .child(when(move || room::compact() && row().quota.is_some(), move || view().pt_0p5().child(glance())));
        let inline_quota =
            when(move || !room::compact() && row().quota.is_some(), move || view().pr_1().child(glance()));
        let chevron = move || if opened.get() { Icon::ChevronDown } else { Icon::ChevronRight };
        let spoken = move || {
            let state = if opened.get() {
                tr("app.widgets_agents.hide_its_settings")
            } else {
                tr("app.widgets_agents.show_its_settings")
            };
            Some(agent.with(|agent| agent.spoken(&state)))
        };
        let head = nsh_base::button()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap_3()
            .pl_3()
            .pr_2()
            .py_2p5()
            .style_when(move || row().act.is_empty(), |s| s.pr_3())
            .focus_visible(focus_ring)
            .accessibility_label(spoken)
            .on_press(move || open.update(|open| *open = if opened.get_untracked() { None } else { Some(key.get()) }))
            .nav_focus_in_scope(2, 10, false, move || {
                open.update(|open| *open = if opened.get_untracked() { None } else { Some(key.get()) });
                true
            })
            .child(
                glyph_tile(agent.with_untracked(|agent| agent.glyph))
                    .style_when(move || row().disabled, |s| s.opacity(0.5)),
            )
            .child(words)
            .child(inline_quota)
            .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon_of(chevron, 14.0)));
        let act = when(
            move || !row().act.is_empty(),
            move || {
                let spoken = move || agent.with(|agent| SharedString::from(format!("{} {}", agent.act, agent.name)));
                view().flex_shrink_0().pr_3().child(
                    row_button(move || row().act, false)
                        .accessibility_label(move || Some(spoken()))
                        .on_press(move || on_act(&key.get()))
                        .nav_focus_in_scope(2, 11, false, move || {
                            on_act(&key.get());
                            true
                        }),
                )
            },
        );
        let shown =
            when(move || opened.get(), move || view().pl(px(TILE + 24.0)).pr_3().pt_1().pb_3().child(body(key.get())));
        let row_head = view()
            .flex_row()
            .items_center()
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .child(head)
            .child(act);
        view()
            .style_when(move || at.get() > 0, |s| s.border_t(px(1.0)).border_color(crate::ui::paint::BORDER))
            .style_when(move || opened.get(), |s| s.bg(|| theme().muted.opacity(0.35)))
            .child(row_head)
            .child(shown)
    };
    card().child(each(all, |agent: &AgentRow| agent.key.clone(), row))
}

fn card() -> View {
    view()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .overflow_hidden()
}

/// Width of the rail of agents beside the chosen one, on a wide window.
const AGENT_RAIL: f32 = 204.0;
/// Maximum height of the desktop split card so the agent rail and detail pane scroll independently
/// and the detail view never drifts off-screen when many agents are configured.
const AGENT_SPLIT_MAX_H: f32 = 520.0;

/// A computer's configured agents for Settings: a scrollable rail of them beside the chosen one's
/// sticky header (its Use in Icebow switch and primary action) and scrollable detail body. On a
/// narrow window the rail becomes a horizontal chip strip above it. A `+` button in the rail
/// header (or pinned at the end of the chip strip) triggers `on_add` to open the searchable Add
/// Agent catalog. When no agents are configured yet, renders a focused empty state with a primary
/// `Add agent` button.
pub fn agent_split<B: IntoElement + 'static>(
    all: impl Fn() -> Vec<AgentRow> + Copy + 'static,
    picked: Signal<SharedString>,
    on_add: impl Fn() + Copy + 'static,
    on_act: impl Fn(&SharedString) + Copy + 'static,
    on_toggle: impl Fn(&SharedString, bool) + Copy + 'static,
    body: impl Fn(SharedString) -> B + Copy + 'static,
) -> View {
    let first = |list: &[AgentRow]| {
        list.iter()
            .find(|agent| agent.usual)
            .or_else(|| list.first())
            .map(|agent| agent.key.clone())
            .unwrap_or_default()
    };
    let chosen = computed(move || {
        let list = all();
        let current = picked.get();
        list.iter().find(|agent| agent.key == current).cloned().or_else(|| {
            let key = first(&list);
            list.into_iter().find(|agent| agent.key == key)
        })
    });
    let chosen_key =
        computed(move || chosen.with(|agent| agent.as_ref().map(|agent| agent.key.clone()).unwrap_or_default()));
    let has_any = computed(move || !all().is_empty());
    let compact = computed(room::compact);

    let pickable = move |agent: ReadSignal<AgentRow>| {
        let key = stored(agent.with_untracked(|agent| agent.key.clone()));
        let is_chosen = computed(move || chosen_key.get() == key.get());
        let spoken = move || {
            let state = if is_chosen.get() {
                tr("app.widgets_agents.selected")
            } else {
                tr("app.widgets_agents.show_its_settings")
            };
            Some(agent.with(|agent| agent.spoken(&state)))
        };
        nsh_base::button()
            .flex_row()
            .items_center()
            .rounded(crate::ui::paint::CORNER_MD)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.55)))
            .active(|s| s.bg(crate::ui::paint::BORDER))
            .focus_visible(focus_ring)
            .selected(move || is_chosen.get())
            .style_when(move || is_chosen.get(), |s| s.bg(crate::ui::paint::SELECTION))
            .accessibility_label(spoken)
            .on_press(move || picked.set(key.get()))
            .nav_focus_in_trap(2, 50, false, move || {
                picked.set(key.get());
                true
            })
    };
    let off = move |agent: ReadSignal<AgentRow>| move || agent.with(|agent| agent.disabled);
    let chip = move |agent: ReadSignal<AgentRow>, _| {
        pickable(agent)
            .flex_shrink_0()
            .gap_1p5()
            .h(px(room::control()))
            .px_2p5()
            .child(
                view()
                    .style_when(off(agent), |s| s.opacity(0.5))
                    .child(icon(agent.with_untracked(|agent| agent.glyph), 15.0)),
            )
            .child(
                label(move || agent.get().name, Type::Step)
                    .font_weight(FontWeight::MEDIUM)
                    .number_of_lines(1)
                    .style_when(off(agent), |s| s.text_color(crate::ui::paint::MUTED_FG)),
            )
            .child(when(move || agent.with(|agent| agent.usual), || pill(Tr("common.default"), false)))
            .child(when(off(agent), || pill(Tr("common.off"), true)))
    };
    let rail_item = move |agent: ReadSignal<AgentRow>, _| {
        let marks = view()
            .flex_row()
            .items_center()
            .min_w(px(0.0))
            .overflow_hidden()
            .gap_1p5()
            .child(when(move || agent.with(|agent| agent.usual), || pill(Tr("common.default"), false)))
            .child(when(off(agent), || pill(Tr("common.off"), true)))
            .child(dynamic(move || {
                let current = agent.get();
                untracked(|| current.glance())
            }))
            .child(when(
                move || agent.with(|agent| !agent.usual && !agent.disabled && agent.quota.is_none()),
                move || {
                    let caption = move || {
                        agent.with(|agent| if agent.act.is_empty() { agent.says.clone() } else { agent.act.clone() })
                    };
                    label(caption, Type::Micro)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::MUTED_FG)
                },
            ));
        pickable(agent)
            .w_full()
            .overflow_hidden()
            .gap_2p5()
            .p_2()
            .child(glyph_tile(agent.with_untracked(|agent| agent.glyph)).style_when(off(agent), |s| s.opacity(0.5)))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(
                        label(move || agent.get().name, Type::Step)
                            .font_weight(FontWeight::MEDIUM)
                            .number_of_lines(1)
                            .style_when(off(agent), |s| s.text_color(crate::ui::paint::MUTED_FG)),
                    )
                    .child(marks),
            )
    };
    let add_button = move || {
        nsh_base::button()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(crate::ui::paint::CORNER_MD)
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.55)).text_color(crate::ui::paint::FOREGROUND))
            .active(|s| s.bg(crate::ui::paint::BORDER))
            .focus_visible(focus_ring)
            .test_id("agents-add")
            .accessibility_label(tr("app.widgets_agents.add_agent"))
            .child(hint_on(tr("app.widgets_agents.add_agent"), Placement::Bottom))
            .on_press(on_add)
            .nav_focus_in_trap(2, 49, false, move || {
                on_add();
                true
            })
            .child(icon(Icon::Plus, 15.0))
    };
    let strip = move || {
        view()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .border_b(px(1.0))
            .border_color(crate::ui::paint::BORDER)
            .bg(|| theme().muted.opacity(0.28))
            .child(scroll().horizontal().flex_1().min_w(px(0.0)).child(
                view().flex_row().items_center().gap_1p5().pl_2p5().pr_2().py_2().child(each(
                    all,
                    |agent: &AgentRow| agent.key.clone(),
                    chip,
                )),
            ))
            .child(
                view()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .border_l(px(1.0))
                    .border_color(crate::ui::paint::BORDER)
                    .px_2()
                    .py_2()
                    .child(add_button().size(px(room::control()))),
            )
    };
    let rail = move || {
        let side = if room::fingers() { 28.0 } else { 24.0 };
        let slop = if room::fingers() { ((room::touch_target() - side) / 2.0).max(0.0) } else { 0.0 };
        let rail_head = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_1()
            .pl_2()
            .pr_0p5()
            .py_0p5()
            .child(
                label(Tr("app.widgets_agents.agents"), Type::Micro)
                    .font_weight(STRONG)
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(add_button().size(px(side)).hit_slop(EdgeInsets {
                top: px(slop),
                right: px(slop),
                bottom: px(slop),
                left: px(slop),
            }));
        view()
            .w(px(AGENT_RAIL))
            .flex_shrink_0()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(|| theme().muted.opacity(0.28))
            .border_r(px(1.0))
            .border_color(crate::ui::paint::BORDER)
            .child(view().flex_shrink_0().px_2().pt_2().pb_1().child(rail_head))
            .child(
                scroll()
                    .flex_shrink(1.0)
                    .min_h(px(0.0))
                    .label(Tr("app.widgets_agents.agents"))
                    .test_id("agents-rail")
                    .child(view().px_2().pb_2().gap_1().child(each(
                        all,
                        |agent: &AgentRow| agent.key.clone(),
                        rail_item,
                    ))),
            )
    };

    let row = move || {
        chosen.get().unwrap_or_else(|| AgentRow {
            key: SharedString::default(),
            glyph: Icon::Terminal,
            name: SharedString::default(),
            version: SharedString::default(),
            says: SharedString::default(),
            usual: false,
            disabled: false,
            toggleable: false,
            act: SharedString::default(),
            quota: None,
            model: SharedString::default(),
        })
    };
    let act = move || {
        when(
            move || !row().act.is_empty(),
            move || {
                let spoken = move || row().act.to_string() + " " + &row().name;
                row_button(move || row().act, false)
                    .accessibility_label(move || Some(SharedString::from(spoken())))
                    .on_press(move || on_act(&chosen_key.get()))
                    .nav_focus_in_trap(2, 60, false, move || {
                        on_act(&chosen_key.get());
                        true
                    })
            },
        )
    };
    let switch = move || {
        when(
            move || row().toggleable,
            move || {
                toggle(
                    tr("app.widgets_agents.use_in_icebow"),
                    move || !row().disabled,
                    move |on| on_toggle(&chosen_key.get(), on),
                )
            },
        )
    };
    let glyph = move || {
        dynamic(move || {
            let glyph = row().glyph;
            untracked(move || glyph_tile(glyph).style_when(move || row().disabled, |s| s.opacity(0.5)))
        })
    };
    let under = move || {
        let row = row();
        introduced(&row.key, row.says)
    };
    let header = move || {
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_3()
            .px_4()
            .py_3p5()
            .border_b(px(1.0))
            .border_color(crate::ui::paint::BORDER)
            .test_id("agents-detail-header")
            .child(glyph())
            .child(view().flex_1().min_w(px(0.0)).overflow_hidden().gap_0p5().child(named(row, Type::Body)).child(
                when(
                    move || !under().is_empty(),
                    move || label(under, Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG),
                ),
            ))
            .child(view().flex_row().flex_shrink_0().items_center().gap_2().child(act()).child(switch()))
    };
    let detail_body = move || {
        dynamic(move || {
            let is_compact = compact.get();
            untracked(move || {
                let content = view().px_4().py_3p5().child(dynamic(move || {
                    let key = chosen_key.get();
                    untracked(move || body(key).into_element())
                }));
                if is_compact {
                    content.into_element()
                } else {
                    scroll().flex_shrink(1.0).min_h(px(0.0)).test_id("agents-detail-body").child(content).into_element()
                }
            })
        })
    };
    let detail = move || {
        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .test_id("agents-detail")
            .child(when(move || chosen.with(Option::is_some), header))
            .child(detail_body())
    };
    let empty_state = move || {
        view()
            .w_full()
            .items_center()
            .justify_center()
            .px_6()
            .py_8()
            .gap_3()
            .test_id("agents-empty")
            .child(glyph_tile(Icon::Agent))
            .child(
                view()
                    .items_center()
                    .gap_1()
                    .max_w(px(360.0))
                    .child(label(Tr("app.widgets_agents.none_added"), Type::Body).font_weight(STRONG))
                    .child(
                        label(Tr("app.widgets_agents.none_added_about"), Type::Step)
                            .text_pretty()
                            .text_center()
                            .text_color(crate::ui::paint::MUTED_FG),
                    ),
            )
            .child(
                button(Variant::Primary, Size::Md, Tr("app.widgets_agents.add_agent"))
                    .test_id("agents-empty-add")
                    .on_press(on_add)
                    .nav_focus_in_trap(2, 49, false, move || {
                        on_add();
                        true
                    }),
            )
    };
    card()
        .test_id("agents-split")
        .style_when(move || has_any.get() && !compact.get(), |s| s.flex_row().max_h(px(AGENT_SPLIT_MAX_H)))
        .child(when(move || !has_any.get(), empty_state))
        .child(when(move || has_any.get() && compact.get(), strip))
        .child(when(move || has_any.get() && !compact.get(), rail))
        .child(when(move || has_any.get(), detail))
}
