/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] Writes an inline `<svg>` as a document of its own, for `resvg` to draw.
//!
//! A plain copy of the tree would lose what the page's CSS says about it, and one odd
//! attribute, which HTML allows and XML does not, would lose all of it. So this writes only what
//! `resvg` can read, with the computed styles in place of the ones that led to them.

use html5ever::{local_name, ns};
use js::context::JSContext;
use rustc_hash::FxHashSet;
use script_bindings::codegen::GenericBindings::DocumentFragmentBinding::DocumentFragmentMethods;
use style::color::ColorSpace;
use style::properties::{ComputedValues, LonghandId, PropertyDeclarationId};
use style::servo_arc::Arc as ServoArc;
use style::url::ComputedUrl;
use style::values::computed::{Color, SVGPaint};
use style::values::generics::svg::SVGPaintKind;

use crate::dom::bindings::codegen::Bindings::DocumentBinding::DocumentMethods;
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::str::DOMString;
use crate::dom::characterdata::CharacterData;
use crate::dom::documentfragment::DocumentFragment;
use crate::dom::element::Element;
use crate::dom::node::{Node, NodeTraits};
use crate::dom::text::Text;

/// Deeper trees than this are cut off, so that they cannot use up the stack.
const MAX_DEPTH: usize = 200;

/// Inherited properties that `resvg` knows, other than colours and paints.
const INHERITED: [(LonghandId, &str); 11] = [
    (LonghandId::ClipRule, "clip-rule"),
    (LonghandId::FillOpacity, "fill-opacity"),
    (LonghandId::FillRule, "fill-rule"),
    (LonghandId::StrokeDasharray, "stroke-dasharray"),
    (LonghandId::StrokeDashoffset, "stroke-dashoffset"),
    (LonghandId::StrokeLinecap, "stroke-linecap"),
    (LonghandId::StrokeLinejoin, "stroke-linejoin"),
    (LonghandId::StrokeMiterlimit, "stroke-miterlimit"),
    (LonghandId::StrokeOpacity, "stroke-opacity"),
    (LonghandId::StrokeWidth, "stroke-width"),
    (LonghandId::TextAnchor, "text-anchor"),
];

const FONT: [(LonghandId, &str); 4] = [
    (LonghandId::FontFamily, "font-family"),
    (LonghandId::FontSize, "font-size"),
    (LonghandId::FontStyle, "font-style"),
    (LonghandId::FontWeight, "font-weight"),
];

/// What is kept of a `style` attribute, because it is not taken from the computed style.
const KEPT_DECLARATIONS: [&str; 14] = [
    "baseline-shift",
    "clip-path",
    "dominant-baseline",
    "filter",
    "isolation",
    "letter-spacing",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "mix-blend-mode",
    "paint-order",
    "text-decoration",
    "transform",
];

pub(crate) struct Picture {
    pub(crate) xml: String,
    /// Whether it uses parts of other `<svg>` elements, or tried to.
    pub(crate) refers_outside: bool,
}

pub(crate) fn picture_of(cx: &mut JSContext, root: &Element) -> Picture {
    let mut writer = Writer::default();
    writer.open(root, None, Place::Root);
    writer.children(root, root.style_if_any().as_deref(), Place::Inside, 0);

    // Parts of other elements, such as the symbols of a sprite.
    let mut refers_outside = false;
    let document = root.owner_document();
    let shadow_root = root.upcast::<Node>().containing_shadow_root();
    while let Some(id) = writer.wanted.pop() {
        if !writer.ids.insert(id.clone()) {
            continue;
        }
        refers_outside = true;
        let element = shadow_root
            .as_ref()
            .and_then(|root| {
                root.upcast::<DocumentFragment>()
                    .GetElementById(cx, DOMString::from(id.as_str()))
            })
            .or_else(|| document.GetElementById(cx, DOMString::from(id.as_str())));
        if let Some(element) = element {
            writer.xml.push_str("<defs>");
            writer.element(&element, None, Place::Outside, 0);
            writer.xml.push_str("</defs>");
        }
    }
    writer.xml.push_str("</svg>");
    Picture {
        xml: writer.xml,
        refers_outside,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// The `<svg>` itself. Layout gives it its size, opacity and so on.
    Root,
    Inside,
    /// Part of another tree. Its styles come from where it is used.
    Outside,
}

#[derive(Default)]
struct Writer {
    xml: String,
    /// What has been written, by its `id`.
    ids: FxHashSet<String>,
    /// What has been referred to.
    wanted: Vec<String>,
}

impl Writer {
    fn element(
        &mut self,
        element: &Element,
        parent: Option<&ComputedValues>,
        place: Place,
        depth: usize,
    ) {
        if *element.namespace() != ns!(svg) || !is_plain_name(element.local_name()) {
            return;
        }
        if matches!(
            &**element.local_name(),
            "title" | "desc" | "metadata" | "script" | "foreignObject"
        ) {
            return;
        }
        self.open(element, parent, place);
        let style = element.style_if_any();
        self.children(element, style.as_deref(), place, depth);
        self.xml.push_str("</");
        self.xml.push_str(element.local_name());
        self.xml.push('>');
    }

    fn children(
        &mut self,
        element: &Element,
        style: Option<&ComputedValues>,
        place: Place,
        depth: usize,
    ) {
        if depth == MAX_DEPTH {
            return;
        }
        let holds_text = matches!(
            &**element.local_name(),
            "text" | "tspan" | "textPath" | "style" | "a"
        );
        for child in element.upcast::<Node>().children() {
            if let Some(child) = child.downcast::<Element>() {
                self.element(child, style, place, depth + 1);
            } else if holds_text && child.is::<Text>() {
                let text = child.downcast::<CharacterData>().unwrap();
                escape(&text.data(), &mut self.xml);
            }
        }
    }

    /// Writes the start tag.
    fn open(&mut self, element: &Element, parent: Option<&ComputedValues>, place: Place) {
        self.xml.push('<');
        self.xml.push_str(element.local_name());
        if place == Place::Root {
            self.xml.push_str(
                r#" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink""#,
            );
        }

        let mut declarations = String::new();
        let mut written: Vec<&str> = Vec::new();
        for attr in element.attrs().borrow().iter() {
            let local_name = &**attr.local_name();
            let value = attr.value();
            let value: &str = &value;
            let name = if *attr.namespace() == ns!(xlink) && local_name == "href" {
                "xlink:href"
            } else if *attr.namespace() == ns!() &&
                (is_plain_name(local_name) ||
                    matches!(local_name, "xlink:href" | "xml:space"))
            {
                local_name
            } else {
                continue;
            };
            match name {
                "xmlns" => continue,
                "style" => {
                    if place != Place::Root {
                        keep_declarations(value, place, &mut declarations);
                    }
                    self.find_references(&declarations);
                    continue;
                },
                "opacity" | "display" | "visibility" if place == Place::Root => continue,
                "id" => {
                    self.ids.insert(value.to_owned());
                },
                "href" | "xlink:href" => {
                    if let Some(id) = value.trim().strip_prefix('#') {
                        self.wanted.push(id.to_owned());
                    }
                },
                _ => self.find_references(value),
            }
            // The same name twice is an error in XML.
            if written.contains(&name) {
                continue;
            }
            self.xml.push(' ');
            self.xml.push_str(name);
            self.xml.push_str("=\"");
            escape(value, &mut self.xml);
            self.xml.push('"');
            written.push(name);
        }

        if place != Place::Outside &&
            let Some(style) = element.style_if_any()
        {
            self.computed_declarations(element, &style, parent, place, &mut declarations);
        }
        if !declarations.is_empty() {
            self.xml.push_str(" style=\"");
            escape(&declarations, &mut self.xml);
            self.xml.push('"');
        }
        self.xml.push('>');
    }

    /// Adds what the computed style says and `resvg` would not find out: everything for the
    /// root, and only what differs from the parent for the rest.
    fn computed_declarations(
        &mut self,
        element: &Element,
        style: &ServoArc<ComputedValues>,
        parent: Option<&ComputedValues>,
        place: Place,
        declarations: &mut String,
    ) {
        let has = |name: &str| {
            element
                .attrs()
                .borrow()
                .iter()
                .any(|attr| *attr.namespace() == ns!() && **attr.local_name() == *name)
        };
        let mut add = |name: &str, value: &str| {
            declarations.push_str(name);
            declarations.push(':');
            declarations.push_str(value);
            declarations.push(';');
        };

        let color = |style: &ComputedValues| style.slow_clone_color();
        if parent.is_none_or(|parent| color(parent) != color(style)) || has("color") {
            add("color", &absolute(&Color::Absolute(color(style)), style));
        }

        let shares_all = parent.is_some_and(|parent| {
            std::ptr::eq(style.get_inherited_svg(), parent.get_inherited_svg())
        });
        for (name, of) in [
            (
                "fill",
                (|style| style.slow_clone_fill()) as fn(&ComputedValues) -> SVGPaint,
            ),
            ("stroke", |style| style.slow_clone_stroke()),
        ] {
            if !shares_all && parent.is_none_or(|parent| of(parent) != of(style)) || has(name) {
                let paint = of(style);
                if let Some(paint) = self.paint(&paint, style) {
                    add(name, &paint);
                }
            }
        }
        let value =
            |style: &ComputedValues, id| style.computed_value_to_string(longhand(id));
        for (id, name) in INHERITED {
            if shares_all && !has(name) {
                continue;
            }
            let own = value(style, id);
            if has(name) || parent.is_none_or(|parent| value(parent, id) != own) {
                add(name, &own);
            }
        }

        let local_name = element.local_name();
        if matches!(&**local_name, "text" | "tspan" | "textPath") {
            for (id, name) in FONT {
                let own = value(style, id);
                if *local_name == local_name!("text") ||
                    parent.is_none_or(|parent| value(parent, id) != own)
                {
                    add(name, &own);
                }
            }
        }
        if *local_name == local_name!("stop") {
            let color = style.slow_clone_stop_color();
            add("stop-color", &absolute(&color, style));
            add("stop-opacity", &value(style, LonghandId::StopOpacity));
        }

        if place == Place::Root {
            return;
        }
        let opacity = style.slow_clone_opacity();
        if opacity != 1. || has("opacity") {
            add("opacity", &opacity.to_string());
        }
        if style.slow_clone_display().is_none() {
            add("display", "none");
        }
        let visibility = value(style, LonghandId::Visibility);
        if has("visibility") ||
            parent.is_some_and(|parent| value(parent, LonghandId::Visibility) != visibility)
        {
            add("visibility", &visibility);
        }
    }

    fn paint(&mut self, paint: &SVGPaint, style: &ComputedValues) -> Option<String> {
        match &paint.kind {
            SVGPaintKind::None => Some("none".to_owned()),
            // A symbol that is used elsewhere takes the colour from there.
            SVGPaintKind::Color(Color::CurrentColor)
                if style.slow_clone_color().alpha == 1. =>
            {
                Some("currentColor".to_owned())
            },
            SVGPaintKind::Color(color) => Some(absolute(color, style)),
            SVGPaintKind::PaintServer(url) => {
                let id = match url {
                    ComputedUrl::Valid(url) => url.fragment()?.to_owned(),
                    ComputedUrl::Invalid(url) => url.strip_prefix('#')?.to_owned(),
                };
                let paint = format!("url(#{id})");
                self.wanted.push(id);
                Some(paint)
            },
            SVGPaintKind::ContextFill | SVGPaintKind::ContextStroke => None,
        }
    }

    /// Notes what `url(#...)` refers to.
    fn find_references(&mut self, value: &str) {
        for rest in value.split("url(").skip(1) {
            let target = rest.split(')').next().unwrap_or_default();
            let target = target.trim().trim_matches(['"', '\'']);
            if let Some(id) = target.strip_prefix('#') {
                self.wanted.push(id.to_owned());
            }
        }
    }
}

fn longhand(id: LonghandId) -> PropertyDeclarationId<'static> {
    PropertyDeclarationId::Longhand(id)
}

/// `resvg` only knows the older ways to write a colour.
fn absolute(color: &Color, style: &ComputedValues) -> String {
    let color = color
        .resolve_to_absolute(&style.slow_clone_color())
        .to_color_space(ColorSpace::Srgb);
    let [red, green, blue, alpha] = *color.raw_components();
    let byte = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
    let (red, green, blue) = (byte(red), byte(green), byte(blue));
    if alpha >= 1. {
        format!("#{red:02x}{green:02x}{blue:02x}")
    } else {
        format!("rgba({red},{green},{blue},{})", alpha.max(0.))
    }
}

fn keep_declarations(style: &str, place: Place, declarations: &mut String) {
    for declaration in style.split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        // There is no computed style for what comes from elsewhere.
        let is_kept = place == Place::Outside || KEPT_DECLARATIONS.contains(&name.as_str());
        if is_kept && is_plain_name(&name) && !value.contains("var(") {
            declarations.push_str(&name);
            declarations.push(':');
            declarations.push_str(value.trim());
            declarations.push(';');
        }
    }
}

fn is_plain_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') &&
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn escape(text: &str, xml: &mut String) {
    for c in text.chars() {
        match c {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '"' => xml.push_str("&quot;"),
            '\t' => xml.push_str("&#9;"),
            '\n' => xml.push_str("&#10;"),
            '\r' => xml.push_str("&#13;"),
            // No other control characters may be in XML, in any form.
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {},
            c => xml.push(c),
        }
    }
}
