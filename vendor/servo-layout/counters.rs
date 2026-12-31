/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] CSS counters, which Servo lacks: it numbered every list item 0.
//!
//! Boxes are built in parallel and only where something changed, but counters depend on
//! everything before them. So the first box that needs a counter makes one pass over the whole
//! document, and the others look up what it found. A box that is not rebuilt keeps its
//! number, even if an item was added before it elsewhere in the document.
//!
//! <https://drafts.csswg.org/css-lists-3/#auto-numbering>

use web_atoms::{local_name, ns};
use layout_api::{LayoutElement, LayoutNode, PseudoElementChain};
use rustc_hash::FxHashMap;
use script::layout_dom::ServoLayoutNode;
use style::Atom;
use style::counter_style::{CounterStyle, Symbol, SymbolsType};
use style::dom::OpaqueNode;
use style::properties::ComputedValues;
use style::selector_parser::PseudoElement;
use style::values::generics::counters::{Content, ContentItem};

use crate::context::LayoutContext;
use crate::dom_traversal::NodeAndStyleInfo;
use crate::style_ext::{Display, DisplayGeneratingBox, DisplayInside};

/// The values of the counters in scope at one place, outermost first.
type Snapshot = Vec<(Atom, Vec<i32>)>;

#[derive(Default)]
pub(crate) struct CounterMap {
    found: FxHashMap<(OpaqueNode, Option<PseudoElement>), Snapshot>,
}

impl CounterMap {
    fn new(context: &LayoutContext, node: ServoLayoutNode) -> Self {
        let mut root = node;
        // SAFETY: Only used to find the root. Every node on the way was styled in this layout,
        // and nothing here touches the layout data of nodes that other threads may be building.
        #[allow(unsafe_code)]
        while let Some(parent) = unsafe { root.dangerous_flat_tree_parent() } {
            root = parent;
        }
        let mut walk = Walk {
            context,
            counters: Default::default(),
            map: Self::default(),
        };
        if root.as_element().is_some() {
            walk.element(root, 0);
        } else {
            for child in root.flat_tree_children() {
                walk.element(child, 0);
            }
        }
        walk.map
    }
}

impl LayoutContext<'_> {
    /// The values of the counters called `name` where `node`, which may be a
    /// pseudo-element, generates its content.
    pub(crate) fn counter_values(&self, node: ServoLayoutNode, name: &Atom) -> Vec<i32> {
        let map = self
            .counters
            .get_or_init(|| CounterMap::new(self, node_without_pseudo(node)));
        let pseudo = match node.pseudo_element_chain() {
            PseudoElementChain {
                primary: Some(PseudoElement::Marker),
                ..
            } => None,
            chain => chain.primary,
        };
        map.found
            .get(&(node.opaque(), pseudo))
            .and_then(|snapshot| snapshot.iter().find(|(known, _)| known == name))
            .map(|(_, values)| values.clone())
            .unwrap_or_else(|| vec![0])
    }
}

fn node_without_pseudo(node: ServoLayoutNode) -> ServoLayoutNode {
    // SAFETY: The parent is only used as a place to start climbing from.
    #[allow(unsafe_code)]
    if node.pseudo_element_chain().is_empty() {
        node
    } else {
        unsafe { node.dangerous_flat_tree_parent() }.unwrap_or(node)
    }
}

struct Walk<'a, 'b> {
    context: &'a LayoutContext<'b>,
    /// For each name, the depth of the element that made a counter, and its value.
    counters: FxHashMap<Atom, Vec<(usize, i32)>>,
    map: CounterMap,
}

impl Walk<'_, '_> {
    fn element(&mut self, node: ServoLayoutNode, depth: usize) {
        let Some(element) = node.as_element() else {
            return;
        };
        let style = node.style(&self.context.style_context);
        let display = Display::from(style.get_box().display);
        if matches!(display, Display::None) {
            return;
        }

        let number = |name| {
            element
                .attribute_as_str(&ns!(), name)
                .and_then(|text| text.trim().parse::<i32>().ok())
        };
        let mut start = None;
        let mut value = None;
        let mut step = 1;
        match *element.local_name() {
            local_name!("ol") => {
                let first = number(&local_name!("start"));
                start = Some(match element.attribute(&ns!(), &local_name!("reversed")) {
                    Some(_) => first.unwrap_or_else(|| items_of(node)).saturating_add(1),
                    None => first.unwrap_or(1).saturating_sub(1),
                });
            },
            local_name!("ul") | local_name!("menu") | local_name!("dir") => start = Some(0),
            local_name!("li") => {
                value = number(&local_name!("value"));
                // SAFETY: Only the name and an attribute of the parent are read.
                #[allow(unsafe_code)]
                let parent = unsafe { node.dangerous_flat_tree_parent() };
                let backwards = parent.and_then(|parent| parent.as_element()).is_some_and(|list| {
                    *list.local_name() == local_name!("ol") &&
                        list.attribute(&ns!(), &local_name!("reversed")).is_some()
                });
                if backwards {
                    step = -1;
                }
            },
            _ => {},
        }

        let list_item = is_list_item(&display);
        self.apply(&style, depth, start, list_item.then_some(step), value);
        if list_item {
            let snapshot = self.snapshot();
            self.map.found.insert((node.opaque(), None), snapshot);
        }

        let info = NodeAndStyleInfo::new(node, style);
        self.pseudo_element(&info, PseudoElement::Before, depth + 1);
        for child in node.flat_tree_children() {
            self.element(child, depth + 1);
        }
        self.pseudo_element(&info, PseudoElement::After, depth + 1);

        // What the children made ends with their parent.
        self.counters.retain(|_, made| {
            while made.last().is_some_and(|(maker, _)| *maker > depth) {
                made.pop();
            }
            !made.is_empty()
        });
    }

    fn pseudo_element(&mut self, info: &NodeAndStyleInfo, kind: PseudoElement, depth: usize) {
        let Some(pseudo) = info.with_pseudo_element(self.context, kind) else {
            return;
        };
        let display = Display::from(pseudo.style.get_box().display);
        if pseudo.style.ineffective_content_property() || matches!(display, Display::None) {
            return;
        }
        self.apply(
            &pseudo.style,
            depth,
            None,
            is_list_item(&display).then_some(1),
            None,
        );
        let counts = match &pseudo.style.get_counters().content {
            Content::Items(items) => items.items.iter().any(|item| {
                matches!(item, ContentItem::Counter(..) | ContentItem::Counters(..))
            }),
            _ => false,
        };
        if counts {
            let snapshot = self.snapshot();
            self.map
                .found
                .insert((info.node.opaque(), Some(kind)), snapshot);
        }
    }

    /// Carries out the counter properties of an element, in the order that the standard gives.
    /// `start`, `step` and `value` are for the `list-item` counter of HTML lists.
    fn apply(
        &mut self,
        style: &ComputedValues,
        depth: usize,
        start: Option<i32>,
        step: Option<i32>,
        value: Option<i32>,
    ) {
        let style = style.get_counters();
        let list_item = Atom::from("list-item");
        for pair in style.counter_reset.iter() {
            self.reset(&pair.name.0, depth, pair.value);
        }
        if let Some(start) = start &&
            !style.counter_reset.iter().any(|pair| pair.name.0 == list_item)
        {
            self.reset(&list_item, depth, start);
        }
        for pair in style.counter_increment.iter() {
            let counter = self.innermost(&pair.name.0, depth);
            *counter = counter.saturating_add(pair.value);
        }
        if let Some(step) = step &&
            !style
                .counter_increment
                .iter()
                .any(|pair| pair.name.0 == list_item)
        {
            let counter = self.innermost(&list_item, depth);
            *counter = counter.saturating_add(step);
        }
        if let Some(value) = value {
            *self.innermost(&list_item, depth) = value;
        }
        for pair in style.counter_set.iter() {
            *self.innermost(&pair.name.0, depth) = pair.value;
        }
    }

    fn reset(&mut self, name: &Atom, depth: usize, value: i32) {
        let made = self.counters.entry(name.clone()).or_default();
        match made.last_mut() {
            // A counter made by an earlier sibling is replaced, not nested.
            Some((maker, counter)) if *maker == depth => *counter = value,
            _ => made.push((depth, value)),
        }
    }

    fn innermost(&mut self, name: &Atom, depth: usize) -> &mut i32 {
        let made = self.counters.entry(name.clone()).or_default();
        if made.is_empty() {
            made.push((depth, 0));
        }
        let last = made.len() - 1;
        &mut made[last].1
    }

    fn snapshot(&self) -> Snapshot {
        self.counters
            .iter()
            .map(|(name, made)| {
                let values = made.iter().map(|(_, value)| *value).collect();
                (name.clone(), values)
            })
            .collect()
    }
}

fn is_list_item(display: &Display) -> bool {
    matches!(
        display,
        Display::GeneratingBox(DisplayGeneratingBox::OutsideInside {
            inside: DisplayInside::Flow { is_list_item: true } |
                DisplayInside::FlowRoot { is_list_item: true },
            ..
        })
    )
}

fn items_of(list: ServoLayoutNode) -> i32 {
    list.flat_tree_children()
        .filter_map(|child| child.as_element())
        .filter(|child| *child.local_name() == local_name!("li"))
        .count() as i32
}

/// Writes a number in one of the styles whose text depends on it. `None` means that the
/// style always looks the same, or that it is not supported.
pub(crate) fn represent(style: &CounterStyle, value: i32) -> Option<String> {
    const LATIN: &str = "abcdefghijklmnopqrstuvwxyz";
    const GREEK: &str = "αβγδεζηθικλμνξοπρστυφχψω";
    let decimal = || Some(value.to_string());
    let name = match style {
        CounterStyle::Name(name) => &name.0,
        CounterStyle::Symbols { ty, symbols } => {
            let texts: Vec<&str> = symbols
                .0
                .iter()
                .map(|symbol| match symbol {
                    Symbol::String(text) => &**text,
                    Symbol::Ident(ident) => &*ident.0,
                })
                .collect();
            let count = texts.len() as i32;
            return match ty {
                SymbolsType::Cyclic => {
                    Some(texts[(value - 1).rem_euclid(count) as usize].to_owned())
                },
                SymbolsType::Fixed if (1..=count).contains(&value) => {
                    Some(texts[(value - 1) as usize].to_owned())
                },
                SymbolsType::Symbolic if value > 0 => {
                    let times = (value - 1) / count + 1;
                    Some(texts[((value - 1) % count) as usize].repeat(times.min(100) as usize))
                },
                SymbolsType::Alphabetic if value > 0 && count > 1 => {
                    Some(alphabetic(value, &texts))
                },
                SymbolsType::Numeric if count > 1 => Some(numeric(value, &texts)),
                _ => decimal(),
            };
        },
        CounterStyle::None | CounterStyle::String(_) => return None,
    };
    let letters = |alphabet: &str| {
        let letters: Vec<String> = alphabet.chars().map(String::from).collect();
        let letters: Vec<&str> = letters.iter().map(String::as_str).collect();
        if value > 0 {
            Some(alphabetic(value, &letters))
        } else {
            decimal()
        }
    };
    let digits = |zero: u32| {
        Some(
            value
                .to_string()
                .chars()
                .map(|digit| match digit.to_digit(10) {
                    Some(digit) => char::from_u32(zero + digit).unwrap_or('?'),
                    None => digit,
                })
                .collect(),
        )
    };
    match &**name {
        "disc" | "circle" | "square" | "disclosure-open" | "disclosure-closed" => None,
        "decimal-leading-zero" => Some(if value < 0 {
            format!("-{:02}", value.unsigned_abs())
        } else {
            format!("{value:02}")
        }),
        "lower-alpha" | "lower-latin" => letters(LATIN),
        "upper-alpha" | "upper-latin" => letters(&LATIN.to_uppercase()),
        "lower-greek" => letters(GREEK),
        "lower-roman" => roman(value).map(|text| text.to_lowercase()).or_else(decimal),
        "upper-roman" => roman(value).or_else(decimal),
        "arabic-indic" => digits(0x660),
        "bengali" => digits(0x9E6),
        "cambodian" | "khmer" => digits(0x17E0),
        "devanagari" => digits(0x966),
        "gujarati" => digits(0xAE6),
        "gurmukhi" => digits(0xA66),
        "kannada" => digits(0xCE6),
        "lao" => digits(0xED0),
        "malayalam" => digits(0xD66),
        "mongolian" => digits(0x1810),
        "myanmar" => digits(0x1040),
        "oriya" => digits(0xB66),
        "persian" => digits(0x6F0),
        "tamil" => digits(0xBE6),
        "telugu" => digits(0xC66),
        "thai" => digits(0xE50),
        "tibetan" => digits(0xF20),
        "cjk-decimal" => Some(numeric(
            value,
            &["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"],
        )),
        // The standard's fallback for a style that is unknown or out of range.
        _ => decimal(),
    }
}

/// `a`, `b`, … `z`, `aa`, `ab`, …
fn alphabetic(value: i32, letters: &[&str]) -> String {
    let count = letters.len() as i32;
    let mut rest = value;
    let mut text = Vec::new();
    while rest > 0 {
        text.push(letters[((rest - 1) % count) as usize]);
        rest = (rest - 1) / count;
    }
    text.iter().rev().copied().collect()
}

fn numeric(value: i32, digits: &[&str]) -> String {
    let base = digits.len() as u32;
    let mut rest = value.unsigned_abs();
    let mut text = Vec::new();
    loop {
        text.push(digits[(rest % base) as usize]);
        rest /= base;
        if rest == 0 {
            break;
        }
    }
    let sign = if value < 0 { "-" } else { "" };
    sign.to_owned() + &text.iter().rev().copied().collect::<String>()
}

fn roman(value: i32) -> Option<String> {
    const PARTS: [(i32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if !(1..4000).contains(&value) {
        return None;
    }
    let mut rest = value;
    let mut text = String::new();
    for (size, letters) in PARTS {
        while rest >= size {
            text.push_str(letters);
            rest -= size;
        }
    }
    Some(text)
}
