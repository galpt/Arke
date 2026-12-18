//! What "Rename by order" draws: the bar over the list, what each row and tile says of its file,
//! and the dragging of files in the order.

use std::sync::Arc;

use arke_core::Entry;
use gpui::{
    AnyElement, App, Context, Div, DragMoveEvent, Entity, SharedString, Stateful, Window, div,
    prelude::*, px, relative,
};
use rust_i18n::t;

use super::super::Explorer;
use super::super::details::TextGhost;
use super::super::media_facts::MediaFacts;
use super::Ordering;
use crate::assets::{Icon, tinted};
use crate::components::{Button, ButtonVariant, Checkbox, field};
use crate::text_input::TextInput;
use crate::theme;

/// A file dragged to another place in the order.
#[derive(Clone)]
struct DraggedPlace(Arc<str>);

/// The line where a dragged file will land: over a row, or left of a tile (`tile`); on the other
/// side for the end of the list (`after`).
fn landing_line(tile: bool, after: bool) -> Div {
    let line = div().absolute().bg(theme::signal());
    if tile {
        let line = line.top_0().bottom_0().w(px(2.));
        if after { line.right_0() } else { line.left_0() }
    } else {
        let line = line.left_0().right_0().h(px(2.));
        if after { line.bottom_0() } else { line.top_0() }
    }
}

/// A few words on a wash.
fn tag(text: impl Into<SharedString>, warning: bool) -> Div {
    div()
        .flex_none()
        .px(theme::s_4())
        .rounded(theme::r_4())
        .bg(if warning {
            theme::danger_wash(false)
        } else {
            theme::wash()
        })
        .text_size(theme::fs_11())
        .text_color(if warning {
            theme::danger()
        } else {
            theme::text_muted()
        })
        .child(text.into())
}

impl Ordering {
    /// The name the file at `ix` is to get, if it is another one.
    fn new_name(&self, ix: usize, entry: &Entry) -> Option<&str> {
        let name = self.names.as_ref().ok()?.get(ix)?;
        (**name != *entry.name).then_some(name)
    }

    /// What the content of `entry` says it is, once read.
    fn facts_of(&self, entry: &Entry) -> Option<MediaFacts> {
        let known = self.facts.get(&entry.name).filter(|k| k.fits(entry));
        known?.facts
    }
}

fn format_tag(facts: MediaFacts, entry: &Entry) -> Div {
    tag(facts.format_text(entry), facts.misnamed())
}

/// Whether the video at `ix` has sound, as an icon that says so under the pointer: a row has no
/// room for the words beside two names.
fn sound_mark(facts: MediaFacts, ix: usize) -> Option<Stateful<Div>> {
    let text = facts.sound_text()?;
    let icon = if facts.has_sound()? {
        Icon::Volume
    } else {
        Icon::VolumeMuted
    };
    Some(
        div()
            .id(("order-sound", ix))
            .flex_none()
            .child(tinted(icon, theme::icon(), theme::text_muted()))
            .tooltip(crate::workspace::tooltip(text)),
    )
}

/// A text box with its name before it.
fn labeled(
    id: &'static str,
    label: impl Into<SharedString>,
    input: &Entity<TextInput>,
    width: gpui::Pixels,
    window: &Window,
    cx: &App,
) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(theme::s_6())
        .child(div().text_color(theme::text_muted()).child(label.into()))
        .child(
            field(input, window, cx)
                .w(width)
                .debug_selector(move || id.to_owned()),
        )
}

impl Explorer {
    /// The bar over the list, while the mode is on.
    pub(in crate::explorer) fn render_ordering_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ordering = self.ordering.as_ref()?;
        let fields = &ordering.fields;
        let (wide, narrow) = (theme::scaled_px(112.), theme::scaled_px(48.));
        let (hint, color) = match &ordering.names {
            Ok(_) => (t!("ordering.hint").into_owned(), theme::text_subtle()),
            Err(problem) => (problem.text(), theme::danger()),
        };
        let boxes = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(theme::s_12())
            .child(labeled(
                "order-prefix",
                t!("ordering.prefix"),
                &fields.prefix,
                wide,
                window,
                cx,
            ))
            .child(labeled(
                "order-suffix",
                t!("ordering.suffix"),
                &fields.suffix,
                wide,
                window,
                cx,
            ))
            .child(labeled(
                "order-start",
                t!("ordering.start"),
                &fields.start,
                narrow,
                window,
                cx,
            ))
            .child(labeled(
                "order-digits",
                t!("ordering.digits"),
                &fields.digits,
                narrow,
                window,
                cx,
            ))
            .child(
                Checkbox::new("order-on-drop", t!("ordering.on_drop"), ordering.on_drop)
                    .key_stop()
                    .on_toggle({
                        let this = cx.entity();
                        move |on, _, cx| {
                            this.update(cx, |this, cx| {
                                if let Some(ordering) = &mut this.ordering {
                                    ordering.on_drop = on;
                                }
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                Button::new("order-rename", t!("ordering.rename"))
                    .variant(ButtonVariant::Primary)
                    .disabled(ordering.running.is_some() || ordering.renames().is_empty())
                    .key_stop()
                    .on_click(cx.listener(|this, _, _, cx| this.rename_to_order(cx))),
            )
            .child(
                Button::new("order-done", t!("ordering.done"))
                    .key_stop()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.end_ordering(cx);
                        window.focus(&this.list_focus, cx);
                    })),
            );
        Some(
            div()
                .debug_selector(|| "ordering-bar".to_owned())
                .flex()
                .flex_col()
                .flex_none()
                .gap(theme::s_6())
                .px(theme::s_12())
                .py(theme::s_8())
                .border_b_1()
                .border_color(theme::line())
                .text_size(theme::fs_12())
                .child(boxes)
                .child(div().text_color(color).child(hint))
                .into_any_element(),
        )
    }

    /// What a row says of its file at the end of its Name column: the name it is to get, and what
    /// it is. The name it has keeps a part of the column of its own.
    pub(in crate::explorer) fn order_note(&self, ix: usize, entry: &Entry) -> Option<Div> {
        let ordering = self.ordering.as_ref()?;
        let name = ordering.new_name(ix, entry).map(|name| {
            div()
                .debug_selector(move || format!("order-name-{ix}"))
                .min_w_0()
                .truncate()
                .text_size(theme::fs_12())
                .text_color(theme::signal())
                .child(format!("→ {name}"))
        });
        let facts = ordering.facts_of(entry);
        Some(
            div()
                .flex()
                .items_center()
                .max_w(relative(0.7))
                .min_w_0()
                .gap(theme::s_6())
                .children(name)
                .children(facts.map(|facts| format_tag(facts, entry)))
                .children(facts.and_then(|facts| sound_mark(facts, ix))),
        )
    }

    /// The same at the bottom of a tile's picture, over it.
    pub(in crate::explorer) fn order_note_on_tile(&self, ix: usize, entry: &Entry) -> Option<Div> {
        let ordering = self.ordering.as_ref()?;
        let facts = ordering.facts_of(entry);
        let sound = facts.and_then(MediaFacts::sound_text);
        let name = ordering
            .new_name(ix, entry)
            .map(|name| div().max_w_full().truncate().child(format!("→ {name}")));
        Some(
            div()
                .absolute()
                .left_0()
                .bottom_0()
                .max_w_full()
                .flex()
                .flex_col()
                .items_start()
                .gap(theme::s_4())
                .px(theme::s_4())
                .rounded(theme::r_4())
                .bg(theme::overlay())
                .text_size(theme::fs_11())
                .text_color(theme::signal())
                .child(
                    div()
                        .flex()
                        .gap(theme::s_4())
                        .children(facts.map(|facts| format_tag(facts, entry)))
                        .children(sound.map(|text| tag(text, false))),
                )
                .children(name),
        )
    }

    /// Makes the row or tile (`tile`) at `ix` one that is dragged to another place in the order,
    /// and shows where a dragged one will land.
    pub(in crate::explorer) fn order_item(
        &self,
        item: Stateful<Div>,
        ix: usize,
        tile: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some(ordering) = &self.ordering else {
            return item;
        };
        let files = ordering.arrangement.files();
        let Some(entry) = files.get(ix) else {
            return item;
        };
        let name = Arc::clone(&entry.name);
        let count = self.moved_with(&name).len();
        let label: SharedString = if count > 1 {
            tn!("info.items", count).into_owned().into()
        } else {
            name.to_string().into()
        };
        let gap = ordering.gap.filter(|_| cx.has_active_drag());
        let after = ix + 1 == files.len() && gap == Some(files.len());
        item.on_drag(DraggedPlace(name), move |_, _, _, cx| {
            cx.new(|_| TextGhost(label.clone()))
        })
        .on_drag_move(
            cx.listener(move |this, e: &DragMoveEvent<DraggedPlace>, _, cx| {
                let (at, bounds) = (e.event.position, e.bounds);
                if !bounds.contains(&at) {
                    return;
                }
                let middle = bounds.center();
                let second_half = if tile {
                    at.x > middle.x
                } else {
                    at.y > middle.y
                };
                this.aim_in_order(ix + usize::from(second_half), cx);
            }),
        )
        .when(gap == Some(ix) || after, |d| {
            d.child(landing_line(tile, after))
        })
    }

    /// A dragged file would land before the file at `gap`.
    fn aim_in_order(&mut self, gap: usize, cx: &mut Context<Self>) {
        if let Some(ordering) = &mut self.ordering
            && ordering.gap.replace(gap) != Some(gap)
        {
            cx.notify();
        }
    }

    /// Takes the files dropped on the list to where the line is.
    pub(in crate::explorer) fn takes_ordered(
        list: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        list.on_drop(cx.listener(|this, dragged: &DraggedPlace, _, cx| {
            let gap = this.ordering.as_mut().and_then(|o| o.gap.take());
            if let Some(gap) = gap {
                let names = this.moved_with(&dragged.0);
                this.place_in_order(&names, gap, cx);
            }
        }))
    }
}
