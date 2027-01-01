use std::collections::{BTreeMap, HashSet};

use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesDecl, BytesStart, Event};
use quick_xml::name::NamespaceResolver;
use quick_xml::reader::NsReader;

use crate::{Crop, Develop, Label, Rating, XmpData, XmpError, ns};

/// Real sidecars nest about a dozen elements. The limit keeps a hostile file
/// from overflowing the stack.
const MAX_DEPTH: usize = 64;

/// Limits for what a hostile file can make the app keep and list. Real photos
/// have a few dozen keywords.
const MAX_KEYWORDS: usize = 1000;
const MAX_KEYWORD_CHARS: usize = 256;
const MAX_COPYRIGHT_CHARS: usize = 1000;

const MASKS: [&str; 4] = [
    "MaskGroupBasedCorrections",
    "GradientBasedCorrections",
    "CircularGradientBasedCorrections",
    "PaintBasedCorrections",
];
const HEALING: [&str; 2] = ["RetouchAreas", "RetouchInfo"];

/// In the names of all its editions.
const LIGHTROOM: &str = "Lightroom";

struct Name {
    uri: Option<String>,
    local: String,
}

impl Name {
    fn is(&self, uri: &str, local: &str) -> bool {
        self.uri.as_deref() == Some(uri) && self.local == local
    }
}

struct Element {
    name: Name,
    attributes: Vec<(Name, String)>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn child(&self, uri: &str, local: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name.is(uri, local))
    }

    fn find(&self, uri: &str, local: &str) -> Option<&Element> {
        if self.name.is(uri, local) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(uri, local))
    }

    /// The value of a property element that holds nothing but text.
    fn simple_value(&self) -> Option<&str> {
        (self.children.is_empty() && self.attributes.is_empty()).then(|| self.text.trim())
    }
}

/// One property of a top-level `rdf:Description`, in attribute or element form.
struct Property<'a> {
    name: &'a Name,
    value: Option<&'a str>,
    element: Option<&'a Element>,
}

impl<'a> Property<'a> {
    /// The items of a list, whichever kind of list it is.
    fn items(&self) -> impl Iterator<Item = &'a Element> + use<'a> {
        self.element
            .into_iter()
            .flat_map(|element| &element.children)
            .flat_map(|list| &list.children)
            .filter(|item| item.name.is(ns::RDF, "li"))
    }
}

pub fn parse(bytes: &[u8]) -> Result<XmpData, XmpError> {
    parse_dated(bytes).map(|(data, _)| data)
}

/// Like `parse`, together with the `xmp:MetadataDate`.
pub(crate) fn parse_dated(bytes: &[u8]) -> Result<(XmpData, Option<String>), XmpError> {
    let root = tree(decode(bytes)?)?;
    let mut data = XmpData::default();
    let mut develop = Develop::default();
    let mut date = None;

    let rdf = root.find(ns::RDF, "RDF");
    data.is_from_lightroom = rdf.is_some_and(is_saved_by_lightroom);
    let descriptions = rdf
        .into_iter()
        .flat_map(|rdf| &rdf.children)
        .filter(|c| c.name.is(ns::RDF, "Description"));
    for property in descriptions.flat_map(properties) {
        let local = property.name.local.as_str();
        let value = property.value;
        match property.name.uri.as_deref() {
            Some(ns::XMP) if local == "Rating" => data.rating = value.and_then(rating),
            Some(ns::XMP) if local == "CreatorTool" => {
                data.is_from_lightroom |= value.is_some_and(|v| v.contains(LIGHTROOM));
            }
            Some(ns::XMP) if local == "MetadataDate" => {
                date = value.map(|v| v.trim().to_owned());
            }
            Some(ns::XMP) if local == "Label" => {
                // As in element form, outer white space is only layout.
                let value = value.map(str::trim);
                data.label = value.and_then(label);
                data.label_cleared = value == Some("");
            }
            Some(ns::TIFF) if local == "Orientation" => {
                data.orientation = value
                    .and_then(|v| v.parse().ok())
                    .filter(|o| (1..=8).contains(o));
            }
            Some(ns::PHOTOSHOP) if local == "SidecarForExtension" => {
                data.sidecar_for_extension = value.map(str::to_owned);
            }
            Some(ns::DC) if local == "subject" => data.keywords = keywords(&property),
            Some(ns::DC) if local == "rights" => data.copyright = copyright(&property),
            Some(ns::CRS) => {
                if let Some(value) = value {
                    develop.fields.insert(local.to_owned(), value.to_owned());
                } else if let Some(element) = property.element {
                    structured(&mut develop, local, element);
                }
            }
            _ => {}
        }
    }

    develop.crop = read_crop(&develop.fields);
    // Applied settings are already in the pixels, as in an exported JPEG.
    let applied = develop
        .fields
        .get("AlreadyApplied")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    data.develop = Some(develop).filter(|d| !applied && has_edits(d));
    Ok((data, date))
}

/// Whether the history inside `element` names Lightroom.
fn is_saved_by_lightroom(element: &Element) -> bool {
    let is_it =
        |name: &Name, value: &str| name.is(ns::EVENT, "softwareAgent") && value.contains(LIGHTROOM);
    let mut attributes = element.attributes.iter();
    attributes.any(|(name, value)| is_it(name, value))
        || is_it(&element.name, &element.text)
        || element.children.iter().any(is_saved_by_lightroom)
}

/// Whether the settings change the picture. A sidecar that only holds
/// bookkeeping must not hide the edits embedded in the photo.
fn has_edits(develop: &Develop) -> bool {
    develop.crop.is_some()
        || !develop.curves.is_empty()
        || develop.look_name.is_some()
        || develop.has_masks
        || develop.has_healing
        || develop.has_point_color
        || develop.has_ai
        || develop
            .fields
            .iter()
            .any(|(name, value)| !value.is_empty() && !is_bookkeeping(name))
}

/// The `Crop*` settings only count through `Develop::crop`, which needs `HasCrop`.
fn is_bookkeeping(name: &str) -> bool {
    matches!(
        name,
        "RawFileName"
            | "Version"
            | "ProcessVersion"
            | "HasSettings"
            | "HasCrop"
            | "AlreadyApplied"
            | "UUID"
    ) || name.starts_with("Supports")
        || name.starts_with("Crop")
}

/// Combines a photo's sidecar with the XMP embedded in it. The sidecar wins
/// field by field; the develop settings count as one field.
pub fn merge(sidecar: Option<XmpData>, embedded: Option<XmpData>) -> XmpData {
    let sidecar = sidecar.unwrap_or_default();
    let embedded = embedded.unwrap_or_default();
    // A cleared label is a value too, so it must not fall through.
    let (label, label_cleared) = if sidecar.label.is_some() || sidecar.label_cleared {
        (sidecar.label, sidecar.label_cleared)
    } else {
        (embedded.label, embedded.label_cleared)
    };
    XmpData {
        rating: sidecar.rating.or(embedded.rating),
        label,
        label_cleared,
        orientation: sidecar.orientation.or(embedded.orientation),
        develop: sidecar.develop.or(embedded.develop),
        sidecar_for_extension: sidecar
            .sidecar_for_extension
            .or(embedded.sidecar_for_extension),
        keywords: if sidecar.keywords.is_empty() {
            embedded.keywords
        } else {
            sidecar.keywords
        },
        copyright: sidecar.copyright.or(embedded.copyright),
        is_from_lightroom: sidecar.is_from_lightroom,
    }
}

pub(crate) fn number(text: &str) -> Option<f32> {
    text.trim().parse().ok().filter(|n: &f32| n.is_finite())
}

fn rating(value: &str) -> Option<Rating> {
    let stars = number(value)?;
    Some(if stars < 0.0 {
        Rating::Rejected
    } else {
        Rating::Stars(stars.min(5.0) as u8)
    })
}

/// Bridge writes `Select`, `Second` and so on; Lightroom writes colour names.
fn label(value: &str) -> Option<Label> {
    Some(match value {
        "" => return None,
        "Select" | "Red" => Label::Red,
        "Second" | "Yellow" => Label::Yellow,
        "Approved" | "Green" => Label::Green,
        "Review" | "Blue" => Label::Blue,
        "To Do" | "Purple" => Label::Purple,
        other => Label::Other(other.to_owned()),
    })
}

fn properties(description: &Element) -> impl Iterator<Item = Property<'_>> {
    let attributes = description.attributes.iter().map(|(name, value)| Property {
        name,
        value: Some(value),
        element: None,
    });
    let elements = description.children.iter().map(|element| Property {
        name: &element.name,
        value: element.simple_value(),
        element: Some(element),
    });
    attributes.chain(elements)
}

fn keywords(property: &Property) -> Vec<String> {
    keyword_list(
        property
            .items()
            .map(|item| item.text.as_str())
            .chain(property.value),
    )
}

/// The different keywords among `found`, within the limits.
pub fn keyword_list(found: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter_map(|keyword| cut(keyword.as_ref(), MAX_KEYWORD_CHARS).map(str::to_owned))
        .filter(|keyword| seen.insert(keyword.clone()))
        .take(MAX_KEYWORDS)
        .collect()
}

fn copyright(property: &Property) -> Option<String> {
    let is_default = |item: &&Element| {
        let mut attributes = item.attributes.iter();
        attributes.any(|(name, value)| name.is(ns::XML, "lang") && value == "x-default")
    };
    let item = property.items().find(is_default);
    let item = item.or_else(|| property.items().next());
    copyright_notice(item.map(|item| item.text.as_str()).or(property.value)?)
}

/// The notice without surrounding spaces, within the limit. `None` if blank.
pub fn copyright_notice(text: &str) -> Option<String> {
    cut(text, MAX_COPYRIGHT_CHARS).map(str::to_owned)
}

/// The start of `text` without surrounding spaces. `None` if it is blank.
fn cut(text: &str, max_chars: usize) -> Option<&str> {
    let text = text.trim();
    let end = text.char_indices().nth(max_chars);
    let text = &text[..end.map_or(text.len(), |(at, _)| at)];
    Some(text.trim_end()).filter(|text| !text.is_empty())
}

/// Records a `crs:` property that is more than a single value.
fn structured(develop: &mut Develop, local: &str, element: &Element) {
    let items = || {
        element
            .children
            .iter()
            .flat_map(|container| &container.children)
            .filter(|c| c.name.is(ns::RDF, "li"))
    };
    if MASKS.contains(&local) {
        develop.has_masks |= items().next().is_some();
    } else if HEALING.contains(&local) {
        develop.has_healing |= items().next().is_some();
    } else if local == "Look" {
        develop.look_name = look_name(element);
    } else if local == "PointColors" {
        // Lightroom writes one swatch of -1 when there is no adjustment.
        develop.has_point_color |=
            items().any(|li| li.text.split(',').any(|v| number(v) != Some(-1.0)));
    } else if local == "LensBlur" {
        let active = struct_field(element, "Active");
        develop.has_ai |= !active.is_some_and(|v| v.trim().eq_ignore_ascii_case("false"));
    } else if element.child(ns::RDF, "Seq").is_some() {
        let points: Option<Vec<_>> = items().map(|li| point(&li.text)).collect();
        if let Some(points) = points.filter(|p| !p.is_empty()) {
            develop.curves.insert(local.to_owned(), points);
        }
    }
}

fn point(text: &str) -> Option<(f32, f32)> {
    let (x, y) = text.split_once(',')?;
    Some((number(x)?, number(y)?))
}

fn look_name(look: &Element) -> Option<String> {
    struct_field(look, "Name")
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// A `crs:` field of a structured property, in any of its written forms.
fn struct_field<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    let body = element.child(ns::RDF, "Description").unwrap_or(element);
    properties(body)
        .find(|p| p.name.is(ns::CRS, name))
        .and_then(|p| p.value)
}

fn read_crop(fields: &BTreeMap<String, String>) -> Option<Crop> {
    if !fields.get("HasCrop")?.eq_ignore_ascii_case("true") {
        return None;
    }
    // A missing edge is the edge of the image; an unreadable one voids the crop.
    let edge = |name: &str, default| fields.get(name).map_or(Some(default), |v| number(v));
    let left = edge("CropLeft", 0.0)?;
    let top = edge("CropTop", 0.0)?;
    let right = edge("CropRight", 1.0)?;
    let bottom = edge("CropBottom", 1.0)?;
    (left < right && top < bottom).then(|| Crop {
        left,
        top,
        right,
        bottom,
        angle: fields
            .get("CropAngle")
            .and_then(|v| number(v))
            .unwrap_or(0.0),
    })
}

/// The text of a UTF-8 packet, without its byte order mark.
pub(crate) fn decode(bytes: &[u8]) -> Result<&str, XmpError> {
    // UTF-16 ASCII without a byte order mark is valid UTF-8, so look for the
    // zero byte of its first character.
    if bytes.iter().take(2).any(|&b| b == 0) {
        return Err(XmpError::Encoding);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| XmpError::Encoding)?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

pub(crate) fn malformed(detail: impl ToString) -> XmpError {
    XmpError::Malformed(detail.to_string())
}

pub(crate) fn unsupported(detail: impl ToString) -> XmpError {
    XmpError::Unsupported(detail.to_string())
}

/// Refuses a document that declares an encoding other than the one `decode`
/// assumes.
fn check_encoding(declaration: &BytesDecl<'_>) -> Result<(), XmpError> {
    let Some(encoding) = declaration.encoding() else {
        return Ok(());
    };
    let encoding = encoding.map_err(malformed)?;
    if ["UTF-8", "US-ASCII"]
        .iter()
        .any(|known| encoding.eq_ignore_ascii_case(known))
    {
        Ok(())
    } else {
        Err(XmpError::Encoding)
    }
}

/// Reads the whole document, resolving every name to its namespace URI.
fn tree(text: &str) -> Result<Element, XmpError> {
    let mut reader = NsReader::from_str(text);
    let mut open: Vec<Element> = Vec::new();
    let mut root = None;
    loop {
        let event = reader.read_event().map_err(malformed)?;
        if open.is_empty() && is_stray(&event) {
            return Err(malformed("content outside the root element"));
        }
        let closed = match event {
            Event::Decl(declaration) => {
                check_encoding(&declaration)?;
                None
            }
            Event::Start(start) => {
                if open.len() == MAX_DEPTH {
                    return Err(malformed("elements nested too deeply"));
                }
                open.push(element(reader.resolver(), &start)?);
                None
            }
            Event::Empty(start) => Some(element(reader.resolver(), &start)?),
            Event::End(_) => open.pop(),
            Event::Text(content) => {
                if let Some(parent) = open.last_mut() {
                    parent.text.push_str(&content.xml10_content());
                }
                None
            }
            Event::CData(content) => {
                if let Some(parent) = open.last_mut() {
                    parent.text.push_str(&content.xml10_content());
                }
                None
            }
            Event::GeneralRef(reference) => {
                if let Some(parent) = open.last_mut() {
                    match reference.resolve_char_ref().map_err(malformed)? {
                        Some(character) => parent.text.push(character),
                        None => parent.text.push_str(
                            resolve_predefined_entity(&reference)
                                .ok_or_else(|| malformed("unknown entity"))?,
                        ),
                    }
                }
                None
            }
            Event::Eof => break,
            _ => None,
        };
        if let Some(element) = closed {
            match open.last_mut() {
                Some(parent) => parent.children.push(element),
                None if root.is_none() => root = Some(element),
                None => return Err(malformed("more than one root element")),
            }
        }
    }
    if !open.is_empty() {
        return Err(malformed("unexpected end of file"));
    }
    root.ok_or_else(|| malformed("no root element"))
}

/// Whether `event` is character data, which may not appear outside the root.
/// White space and the NUL padding of embedded packets are harmless.
fn is_stray(event: &Event<'_>) -> bool {
    match event {
        Event::Text(text) => !text
            .xml10_content()
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '\0')),
        Event::CData(_) | Event::GeneralRef(_) => true,
        _ => false,
    }
}

fn element(resolver: &NamespaceResolver, start: &BytesStart<'_>) -> Result<Element, XmpError> {
    let (namespace, local) = resolver.resolve_element(start.name());
    let name = Name {
        uri: ns::uri(&namespace).map(str::to_owned),
        local: local.as_ref().to_owned(),
    };
    let mut attributes = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(malformed)?;
        if attribute.key.as_namespace_binding().is_some() {
            // The resolver compares namespaces as they are written, so it
            // would take this one for another namespace than it is.
            if attribute.value.contains('&') {
                return Err(unsupported("a namespace is written with a reference"));
            }
            continue;
        }
        let (namespace, local) = resolver.resolve_attribute(attribute.key);
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(malformed)?;
        attributes.push((
            Name {
                uri: ns::uri(&namespace).map(str::to_owned),
                local: local.as_ref().to_owned(),
            },
            value.into_owned(),
        ));
    }
    Ok(Element {
        name,
        attributes,
        children: Vec::new(),
        text: String::new(),
    })
}
