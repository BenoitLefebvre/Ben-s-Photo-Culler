//! Changes values inside a sidecar by splicing its text. The document is
//! never serialized again, so everything else keeps its exact bytes.

use std::collections::BTreeSet;
use std::ops::Range;

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{NamespaceResolver, PrefixDeclaration, ResolveResult};
use quick_xml::reader::NsReader;

use crate::read::{decode, malformed, parse_dated, unsupported};
use crate::{Label, Rating, XmpError, ns, parse};

/// What to change in a sidecar. `None` leaves the property alone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Change {
    pub rating: Option<Rating>,
    /// `Some(None)` clears the label.
    pub label: Option<Option<Label>>,
}

/// Returns `existing` with `change` applied and `xmp:MetadataDate` set to
/// `now_iso`, every other byte unchanged. Without an existing sidecar, starts
/// a new one for a photo with this `extension`.
///
/// Refuses anything `parse` refuses, and any change that would not read back.
pub fn apply(
    existing: Option<&[u8]>,
    change: &Change,
    now_iso: &str,
    extension: &str,
) -> Result<Vec<u8>, XmpError> {
    if now_iso.is_empty() {
        return Err(unsupported("the date of the change is empty"));
    }
    let created;
    let bytes = match existing {
        Some(bytes) => bytes,
        None => {
            created = new_packet(extension)?;
            created.as_bytes()
        }
    };
    let mut expected = parse(bytes)?;
    if change.rating.is_none() && change.label.is_none() {
        return Ok(bytes.to_vec());
    }

    let mut targets = Vec::new();
    if let Some(rating) = change.rating {
        targets.push(Target::new("Rating", &rating_text(rating))?);
        expected.rating = Some(rating);
    }
    if let Some(label) = &change.label {
        let text = label.as_ref().map_or("", label_text);
        targets.push(Target::new("Label", text)?);
        expected.label = label.clone();
        expected.label_cleared = label.is_none();
    }
    targets.push(Target::new("MetadataDate", now_iso)?);

    let text = decode(bytes)?;
    let mark = &bytes[..bytes.len() - text.len()];
    let mut result = mark.to_vec();
    result.extend(splice(text, find_edits(text, targets)?).into_bytes());

    if parse_dated(&result)? != (expected, Some(now_iso.to_owned())) {
        return Err(unsupported("the new values do not read back as requested"));
    }
    Ok(result)
}

/// A property to set.
struct Target {
    local: &'static str,
    /// The new value, escaped.
    value: String,
    found: bool,
}

impl Target {
    fn new(local: &'static str, value: &str) -> Result<Self, XmpError> {
        Ok(Self {
            local,
            value: escape(value)?,
            found: false,
        })
    }
}

struct Edit {
    range: Range<usize>,
    text: String,
}

/// A target in element form whose end tag has not been reached.
struct OpenValue {
    target: usize,
    /// Where the content starts.
    start: usize,
    /// The pieces of character data, between any comments.
    pieces: Vec<Range<usize>>,
}

/// Where missing properties are added, and the prefixes in scope there.
struct Anchor {
    at: usize,
    separator: String,
    xmp_prefix: Option<String>,
    prefixes: BTreeSet<String>,
}

impl Anchor {
    fn new(at: usize, separator: &str, resolver: &NamespaceResolver) -> Self {
        let mut xmp_prefix = None;
        let mut prefixes = BTreeSet::new();
        for (declaration, namespace) in resolver.bindings() {
            // Attributes cannot use the default namespace.
            if let PrefixDeclaration::Named(prefix) = declaration {
                if namespace.0 == ns::XMP {
                    xmp_prefix = Some(prefix.to_owned());
                }
                prefixes.insert(prefix.to_owned());
            }
        }
        Self {
            at,
            separator: separator.to_owned(),
            xmp_prefix,
            prefixes,
        }
    }

    /// The missing properties as attributes. `unbound` are the prefixes the
    /// document uses without declaring them: declaring one would give its
    /// names a meaning.
    fn attributes(&self, targets: &[Target], unbound: &BTreeSet<String>) -> String {
        let separator = &self.separator;
        let mut text = String::new();
        if targets.iter().all(|t| t.found) {
            return text;
        }
        let prefix = self.xmp_prefix.clone().unwrap_or_else(|| {
            let mut prefix = "xmp".to_owned();
            let mut number = 0;
            while self.prefixes.contains(&prefix) || unbound.contains(&prefix) {
                number += 1;
                prefix = format!("xmp{number}");
            }
            text += &format!("{separator}xmlns:{prefix}=\"{}\"", ns::XMP);
            prefix
        });
        for target in targets.iter().filter(|t| !t.found) {
            text += &format!("{separator}{prefix}:{}=\"{}\"", target.local, target.value);
        }
        text
    }
}

/// The `rdf:RDF` element that `parse` reads.
struct Rdf {
    depth: usize,
    name: String,
    empty: bool,
    anchor: Anchor,
}

/// Finds the edits that give every target its value. `text` must be a
/// document that `parse` accepts.
fn find_edits(text: &str, mut targets: Vec<Target>) -> Result<Vec<Edit>, XmpError> {
    let mut reader = NsReader::from_str(text);
    let mut edits = Vec::new();
    let mut unbound = BTreeSet::new();
    let mut depth = 0;
    let mut rdf: Option<Rdf> = None;
    let mut in_rdf = false;
    let mut in_description = false;
    let mut first_description: Option<Anchor> = None;
    let mut open_value: Option<OpenValue> = None;

    loop {
        let event = reader.read_event().map_err(malformed)?;
        match &event {
            Event::Start(start) | Event::Empty(start) => {
                let empty = matches!(event, Event::Empty(_));
                let resolver = reader.resolver();
                note_unbound(resolver, start, &mut unbound)?;
                let content = range_in(text, start)?;
                let after_tag = content.end + if empty { "/>" } else { ">" }.len();
                let (namespace, local) = resolver.resolve_element(start.name());
                let uri = ns::uri(&namespace);
                let local = local.as_ref();
                let level = rdf.as_ref().filter(|_| in_rdf).map(|r| depth - r.depth);

                if let Some(open) = &open_value {
                    return Err(not_simple(&targets[open.target]));
                } else if rdf.is_none() && uri == Some(ns::RDF) && local == "RDF" {
                    in_rdf = !empty;
                    rdf = Some(Rdf {
                        depth,
                        name: start.name().as_ref().to_owned(),
                        empty,
                        anchor: Anchor::new(after_tag, " ", resolver),
                    });
                } else if level == Some(1) && uri == Some(ns::RDF) && local == "Description" {
                    in_description = !empty;
                    let anchor = edit_attributes(text, resolver, start, &mut targets, &mut edits)?;
                    first_description.get_or_insert(anchor);
                } else if level == Some(2)
                    && in_description
                    && uri == Some(ns::XMP)
                    && let Some(index) = targets.iter().position(|t| t.local == local)
                {
                    let target = &mut targets[index];
                    if has_attributes(start)? {
                        return Err(not_simple(target));
                    }
                    target.found = true;
                    if !empty {
                        open_value = Some(OpenValue {
                            target: index,
                            start: after_tag,
                            pieces: Vec::new(),
                        });
                    } else if !target.value.is_empty() {
                        edits.push(Edit {
                            range: content.end..after_tag,
                            text: format!(">{}</{}>", target.value, start.name().as_ref()),
                        });
                    }
                }
                if !empty {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth -= 1;
                if let Some(open) = open_value.take() {
                    replace_content(open, &targets, &mut edits);
                }
                match rdf.as_ref().filter(|_| in_rdf).map(|r| depth - r.depth) {
                    Some(0) => in_rdf = false,
                    Some(1) => in_description = false,
                    _ => {}
                }
            }
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_) => {
                if let Some(open) = &mut open_value {
                    let inner = range_in(text, &event)?;
                    // The markup around the content belongs to the value too.
                    let (before, after) = match event {
                        Event::CData(_) => ("<![CDATA[".len(), "]]>".len()),
                        Event::GeneralRef(_) => ("&".len(), ";".len()),
                        _ => (0, 0),
                    };
                    open.pieces.push(inner.start - before..inner.end + after);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let rdf = rdf.ok_or_else(|| malformed("no rdf:RDF element"))?;
    if let Some(anchor) = first_description {
        edits.push(Edit {
            range: anchor.at..anchor.at,
            text: anchor.attributes(&targets, &unbound),
        });
    } else {
        edits.push(new_description(&rdf, &targets, &unbound));
    }
    Ok(edits)
}

/// Edits the targets among the attributes of a top-level description, and
/// returns the place after its last attribute.
fn edit_attributes(
    text: &str,
    resolver: &NamespaceResolver,
    start: &BytesStart<'_>,
    targets: &mut [Target],
    edits: &mut Vec<Edit>,
) -> Result<Anchor, XmpError> {
    let mut at = range_in(text, start.name().as_ref())?.end;
    let mut separator = " ";
    for attribute in start.attributes() {
        let attribute = attribute.map_err(malformed)?;
        let key = range_in(text, attribute.key.as_ref())?;
        let value = range_in(text, &attribute.value)?;
        // Lay out new attributes like the last one. A tag may hold `a=""b=""`.
        separator = Some(&text[at..key.start])
            .filter(|s| !s.is_empty())
            .unwrap_or(" ");
        at = value.end + "\"".len();

        let (namespace, local) = resolver.resolve_attribute(attribute.key);
        if ns::uri(&namespace) == Some(ns::XMP)
            && let Some(target) = targets.iter_mut().find(|t| t.local == local.as_ref())
        {
            target.found = true;
            edits.push(Edit {
                range: value,
                text: target.value.clone(),
            });
        }
    }
    Ok(Anchor::new(at, separator, resolver))
}

/// Puts the new value in place of the first piece of character data and
/// removes the others. Comments between them stay.
fn replace_content(open: OpenValue, targets: &[Target], edits: &mut Vec<Edit>) {
    let mut value = targets[open.target].value.clone();
    let mut pieces = open.pieces;
    if pieces.is_empty() {
        pieces.push(open.start..open.start);
    }
    for range in pieces {
        edits.push(Edit {
            range,
            text: std::mem::take(&mut value),
        });
    }
}

/// Adds a description to an `rdf:RDF` that has none.
fn new_description(rdf: &Rdf, targets: &[Target], unbound: &BTreeSet<String>) -> Edit {
    let attributes = rdf.anchor.attributes(targets, unbound);
    let prefix = rdf.name.strip_suffix("RDF").unwrap_or_default();
    let description = format!("<{prefix}Description {prefix}about=\"\"{attributes}/>");
    let at = rdf.anchor.at;
    if rdf.empty {
        Edit {
            range: at - "/>".len()..at,
            text: format!(">{description}</{}>", rdf.name),
        }
    } else {
        Edit {
            range: at..at,
            text: description,
        }
    }
}

fn splice(text: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|e| e.range.start);
    let mut result = String::with_capacity(text.len() + 256);
    let mut copied = 0;
    for edit in edits {
        result += &text[copied..edit.range.start];
        result += &edit.text;
        copied = edit.range.end;
    }
    result + &text[copied..]
}

/// Where `part`, borrowed from `text` by the parser, lies in it.
fn range_in(text: &str, part: &str) -> Result<Range<usize>, XmpError> {
    let start = part.as_ptr().addr().wrapping_sub(text.as_ptr().addr());
    let end = start.wrapping_add(part.len());
    if text.get(start..end) == Some(part) {
        Ok(start..end)
    } else {
        Err(malformed("cannot locate a value in the file"))
    }
}

/// Records the undeclared prefixes used by a tag.
fn note_unbound(
    resolver: &NamespaceResolver,
    start: &BytesStart<'_>,
    unbound: &mut BTreeSet<String>,
) -> Result<(), XmpError> {
    if let ResolveResult::Unknown(prefix) = resolver.resolve_element(start.name()).0 {
        unbound.insert(prefix);
    }
    for attribute in start.attributes() {
        let key = attribute.map_err(malformed)?.key;
        if let ResolveResult::Unknown(prefix) = resolver.resolve_attribute(key).0 {
            unbound.insert(prefix);
        }
    }
    Ok(())
}

/// Whether a tag has attributes other than namespace declarations.
fn has_attributes(start: &BytesStart<'_>) -> Result<bool, XmpError> {
    for attribute in start.attributes() {
        let key = attribute.map_err(malformed)?.key;
        if key.as_namespace_binding().is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn not_simple(target: &Target) -> XmpError {
    unsupported(format!("xmp:{} is not a simple value", target.local))
}

fn new_packet(extension: &str) -> Result<String, XmpError> {
    Ok(format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="{}">
  <rdf:Description rdf:about=""
    xmlns:xmp="{}"
    xmlns:photoshop="{}"
   photoshop:SidecarForExtension="{}"/>
 </rdf:RDF>
</x:xmpmeta>
"#,
        ns::RDF,
        ns::XMP,
        ns::PHOTOSHOP,
        escape(extension)?
    ))
}

fn rating_text(rating: Rating) -> String {
    match rating {
        Rating::Rejected => "-1".to_owned(),
        Rating::Stars(stars) => stars.to_string(),
    }
}

fn label_text(label: &Label) -> &str {
    match label {
        Label::Red => "Red",
        Label::Yellow => "Yellow",
        Label::Green => "Green",
        Label::Blue => "Blue",
        Label::Purple => "Purple",
        Label::Other(text) => text,
    }
}

/// Escapes `value` for an attribute in either kind of quote, or for content.
fn escape(value: &str) -> Result<String, XmpError> {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped += "&amp;",
            '<' => escaped += "&lt;",
            '>' => escaped += "&gt;",
            '"' => escaped += "&quot;",
            '\'' => escaped += "&apos;",
            // Written as they are, these would be read as spaces.
            '\t' => escaped += "&#9;",
            '\n' => escaped += "&#10;",
            '\r' => escaped += "&#13;",
            '\0'..' ' | '\u{fffe}' | '\u{ffff}' => {
                return Err(unsupported("a new value has a character XML cannot hold"));
            }
            _ => escaped.push(character),
        }
    }
    Ok(escaped)
}
