//! Keywords and the copyright notice, which are read and never written.

use culler_xmp::{Change, Rating, XmpData, apply, merge, parse};

/// A sidecar with one top-level description holding `attributes` and `body`.
fn sidecar(attributes: &str, body: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    {attributes}>{body}</rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#
    )
}

fn read(attributes: &str, body: &str) -> XmpData {
    parse(sidecar(attributes, body).as_bytes()).unwrap()
}

fn subject(keywords: impl IntoIterator<Item = String>) -> String {
    let items: String = keywords
        .into_iter()
        .map(|k| format!("\n <rdf:li>{k}</rdf:li>"))
        .collect();
    format!("<dc:subject><rdf:Bag>{items}\n</rdf:Bag></dc:subject>")
}

fn keywords(of: &[&str]) -> Vec<String> {
    read("", &subject(of.iter().map(|k| k.to_string()))).keywords
}

fn copyright(items: &str) -> Option<String> {
    let body = format!("<dc:rights><rdf:Alt>{items}</rdf:Alt></dc:rights>");
    read("", &body).copyright
}

#[test]
fn keywords_are_read_in_file_order() {
    assert_eq!(
        keywords(&["Été", " first dance ", "R&amp;B"]),
        ["Été", "first dance", "R&B"]
    );
    assert_eq!(read("", "").keywords, [""; 0]);
    assert_eq!(keywords(&[]), [""; 0]);
    assert_eq!(keywords(&["", "  "]), [""; 0]);
    // Not how it should be written, but clear all the same.
    assert_eq!(read(r#"dc:subject="one""#, "").keywords, ["one"]);
    let bare = "<dc:subject>one</dc:subject>";
    assert_eq!(read("", bare).keywords, ["one"]);
}

#[test]
fn a_repeated_keyword_counts_once_and_case_is_kept() {
    assert_eq!(
        keywords(&["Paris", "paris", "Paris", " Paris"]),
        ["Paris", "paris"]
    );
}

#[test]
fn copyright_is_the_default_language() {
    let both = r#"<rdf:li xml:lang="fr-FR">Droits</rdf:li>
        <rdf:li xml:lang="x-default"> © Someone </rdf:li>"#;
    assert_eq!(copyright(both).as_deref(), Some("© Someone"));
    let other = r#"<rdf:li xml:lang="fr-FR">Droits</rdf:li>"#;
    assert_eq!(copyright(other).as_deref(), Some("Droits"));
    assert_eq!(
        copyright(r#"<rdf:li xml:lang="x-default"> </rdf:li>"#),
        None
    );
    assert_eq!(copyright(""), None);
    let attribute = read(r#"dc:rights="© Someone""#, "");
    assert_eq!(attribute.copyright.as_deref(), Some("© Someone"));
}

#[test]
fn only_dublin_core_counts() {
    let body = subject(["one".to_owned()]).replace("dc:", "xmp:");
    assert_eq!(read("", &body).keywords, [""; 0]);
}

#[test]
fn long_and_many_values_are_cut() {
    let many = read("", &subject((0..5000).map(|n| format!("k{n}")))).keywords;
    assert_eq!(many.len(), 1000);
    assert_eq!(many[999], "k999");

    // Two bytes each: the limit counts characters and never splits one.
    let long = "é".repeat(100_000);
    let read = read(
        &format!(r#"dc:rights="{long}""#),
        &subject([long.clone(), "short".to_owned()]),
    );
    assert_eq!(read.keywords, ["é".repeat(256), "short".to_owned()]);
    assert_eq!(read.copyright, Some("é".repeat(1000)));
}

#[test]
fn the_sidecar_wins_and_gaps_are_filled_from_the_file() {
    let photo = |keyword: &str, copyright: &str| XmpData {
        keywords: vec![keyword.to_owned()],
        copyright: Some(copyright.to_owned()),
        ..XmpData::default()
    };
    let (sidecar, file) = (photo("a", "A"), photo("b", "B"));
    let merged = merge(Some(sidecar.clone()), Some(file.clone()));
    assert_eq!(merged, sidecar);
    assert_eq!(merge(Some(XmpData::default()), Some(file.clone())), file);
    let half = XmpData {
        copyright: None,
        ..sidecar
    };
    let merged = merge(Some(half), Some(file));
    assert_eq!(merged.keywords, ["a"]);
    assert_eq!(merged.copyright.as_deref(), Some("B"));
}

#[test]
fn a_rating_leaves_keywords_and_copyright_byte_identical() {
    // Odd spacing, references, CDATA and a comment, all of which a writer that
    // builds the file anew would lose.
    let body = "<dc:subject >\r\n<rdf:Bag><rdf:li>R&#38;B</rdf:li >\t<!-- x -->\
        <rdf:li><![CDATA[a<b]]></rdf:li></rdf:Bag></dc:subject>\
        <dc:rights><rdf:Alt><rdf:li xml:lang='x-default'>&#xA9;  Someone</rdf:li>\
        </rdf:Alt></dc:rights>";
    let before = sidecar(r#"xmp:Rating="2""#, body);
    let change = Change {
        rating: Some(Rating::Stars(5)),
        ..Change::default()
    };
    let after = apply(
        Some(before.as_bytes()),
        &change,
        "2026-01-02T03:04:05Z",
        "CR3",
    )
    .unwrap();
    let after = String::from_utf8(after).unwrap();
    assert!(after.contains(body), "{after}");
    let (old, new) = (parse(before.as_bytes()), parse(after.as_bytes()));
    let (old, new) = (old.unwrap(), new.unwrap());
    assert_eq!(new.rating, Some(Rating::Stars(5)));
    assert_eq!(new.keywords, ["R&B", "a<b"]);
    assert_eq!(new.copyright.as_deref(), Some("©  Someone"));
    assert_eq!((new.keywords, new.copyright), (old.keywords, old.copyright));
}
