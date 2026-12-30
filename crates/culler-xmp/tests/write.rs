use std::path::Path;

use culler_xmp::{Change, Label, Rating, XmpData, XmpError, apply, parse};

const ATTRIBUTES: &str = include_str!("fixtures/attributes.xmp");
const ELEMENTS: &str = include_str!("fixtures/elements.xmp");
const OTHER_PREFIX: &str = include_str!("fixtures/other_prefix.xmp");
const DEVELOP: &str = include_str!("fixtures/develop.xmp");

const NOW: &str = "2027-01-02T03:04:05-05:00";
const PROPERTIES: [&str; 3] = ["Rating", "Label", "MetadataDate"];

fn rate(rating: Rating) -> Change {
    Change {
        rating: Some(rating),
        label: None,
    }
}

fn five() -> Change {
    rate(Rating::Stars(5))
}

fn set_label(label: Option<Label>) -> Change {
    Change {
        rating: None,
        label: Some(label),
    }
}

fn both(rating: Rating, label: Option<Label>) -> Change {
    Change {
        rating: Some(rating),
        label: Some(label),
    }
}

fn applied(existing: &str, change: &Change) -> String {
    let bytes = apply(Some(existing.as_bytes()), change, NOW, "CR3").unwrap();
    String::from_utf8(bytes).unwrap()
}

/// `text` with each `(from, to)` replaced. Every `from` must occur once, so
/// the expected output is spelled out by hand and nothing else may differ.
fn edited(text: &str, replacements: &[(&str, &str)]) -> String {
    replacements
        .iter()
        .fold(text.to_owned(), |text, (from, to)| {
            assert_eq!(text.matches(from).count(), 1, "{from}");
            text.replacen(from, to, 1)
        })
}

/// A sidecar whose `rdf:RDF` holds `body`, with `xmp` bound on the root.
fn packet(body: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">{body}</rdf:RDF></x:xmpmeta>"#
    )
}

/// Checks the change of one body, spelling out the whole expected body.
#[track_caller]
fn check(body: &str, change: &Change, expected: &str) {
    assert_eq!(applied(&packet(body), change), packet(expected));
}

#[track_caller]
fn check_refused(existing: &str, change: &Change) {
    let result = apply(Some(existing.as_bytes()), change, NOW, "CR3");
    assert!(matches!(result, Err(XmpError::Malformed(_))), "{result:?}");
}

#[track_caller]
fn check_unsupported(existing: &str, change: &Change) {
    let result = apply(Some(existing.as_bytes()), change, NOW, "CR3");
    assert!(
        matches!(result, Err(XmpError::Unsupported(_))),
        "{result:?}"
    );
}

/// `text` without the allowed properties: attributes go with the white space
/// before them, elements lose their content. Plain text search, so that it
/// shares nothing with the code under test.
fn without_allowed(text: &str, prefix: &str) -> String {
    let mut text = text.to_owned();
    for property in PROPERTIES {
        let name = format!("{prefix}:{property}");
        while let Some(at) = text.find(&format!("{name}=\"")) {
            let start = text[..at].trim_end().len();
            let value = at + name.len() + 2;
            let end = value + text[value..].find('"').unwrap() + 1;
            text.replace_range(start..end, "");
        }
        let open = format!("<{name}>");
        if let Some(at) = text.find(&open) {
            let value = at + open.len();
            let end = value + text[value..].find('<').unwrap();
            text.replace_range(value..end, "");
        }
    }
    text
}

#[test]
fn keeps_every_other_byte_of_the_fixtures() {
    // The last fixture has no `xmp:` names, so it also gains the declaration.
    let declaration = "\n    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"";
    for (fixture, prefix, added) in [
        (ATTRIBUTES, "xmp", ""),
        (ELEMENTS, "xmp", ""),
        (OTHER_PREFIX, "xap", ""),
        (DEVELOP, "xmp", declaration),
    ] {
        let output = applied(fixture, &both(Rating::Stars(1), Some(Label::Blue)));
        assert_ne!(output, fixture);
        assert_eq!(
            without_allowed(&output, prefix).replacen(added, "", 1),
            without_allowed(fixture, prefix)
        );
    }
}

#[test]
fn updates_the_attribute_form() {
    let output = applied(ATTRIBUTES, &both(Rating::Stars(5), Some(Label::Red)));
    let expected = edited(
        ATTRIBUTES,
        &[
            ("xmp:Rating=\"3\"", "xmp:Rating=\"5\""),
            ("xmp:Label=\"Green\"", "xmp:Label=\"Red\""),
            (
                "SidecarForExtension=\"CR3\"",
                "SidecarForExtension=\"CR3\"\n    xmp:MetadataDate=\"2027-01-02T03:04:05-05:00\"",
            ),
        ],
    );
    assert_eq!(output, expected);
}

#[test]
fn updates_the_element_form() {
    let output = applied(ELEMENTS, &both(Rating::Stars(5), Some(Label::Red)));
    let expected = edited(
        ELEMENTS,
        &[
            (">4<", ">5<"),
            (">Client &amp; &#x41;lbum<", ">Red<"),
            (
                "raw-settings/1.0/\"",
                "raw-settings/1.0/\"\n    xmp:MetadataDate=\"2027-01-02T03:04:05-05:00\"",
            ),
        ],
    );
    assert_eq!(output, expected);
}

#[test]
fn leaves_a_property_alone_unless_asked() {
    let output = applied(ATTRIBUTES, &five());
    assert!(output.contains("xmp:Label=\"Green\""));
    let output = applied(ATTRIBUTES, &set_label(None));
    assert!(output.contains("xmp:Rating=\"3\""));
    assert!(output.contains("xmp:Label=\"\""));
}

#[test]
fn updates_the_metadata_date_in_both_forms() {
    check(
        r#"<rdf:Description xmp:Rating="1" xmp:MetadataDate="old"/>"#,
        &five(),
        &format!(r#"<rdf:Description xmp:Rating="5" xmp:MetadataDate="{NOW}"/>"#),
    );
    check(
        r#"<rdf:Description xmp:Rating="1"><xmp:MetadataDate>old</xmp:MetadataDate></rdf:Description>"#,
        &five(),
        &format!(
            r#"<rdf:Description xmp:Rating="5"><xmp:MetadataDate>{NOW}</xmp:MetadataDate></rdf:Description>"#
        ),
    );
}

#[test]
fn adds_missing_properties_to_the_first_top_level_description() {
    check(
        r#"<rdf:Bag/><rdf:Description rdf:about=""><a><rdf:Description/></a></rdf:Description><rdf:Description/>"#,
        &both(Rating::Stars(5), Some(Label::Red)),
        &format!(
            r#"<rdf:Bag/><rdf:Description rdf:about="" xmp:Rating="5" xmp:Label="Red" xmp:MetadataDate="{NOW}"><a><rdf:Description/></a></rdf:Description><rdf:Description/>"#
        ),
    );
    check(
        "<rdf:Description />",
        &five(),
        &format!(r#"<rdf:Description xmp:Rating="5" xmp:MetadataDate="{NOW}" />"#),
    );
    // The parser accepts attributes without white space between them.
    check(
        r#"<rdf:Description a=""b=""/>"#,
        &five(),
        &format!(r#"<rdf:Description a=""b="" xmp:Rating="5" xmp:MetadataDate="{NOW}"/>"#),
    );
}

#[test]
fn declares_the_namespace_if_absent() {
    let without = packet(r#"<rdf:Description rdf:about=""/>"#)
        .replace(r#" xmlns:xmp="http://ns.adobe.com/xap/1.0/""#, "");
    let output = applied(&without, &five());
    let expected = edited(
        &without,
        &[(
            r#"rdf:about="""#,
            &format!(
                r#"rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5" xmp:MetadataDate="{NOW}""#
            ),
        )],
    );
    assert_eq!(output, expected);
}

#[test]
fn uses_the_prefix_the_file_uses() {
    let output = applied(OTHER_PREFIX, &both(Rating::Stars(2), Some(Label::Green)));
    let expected = edited(
        OTHER_PREFIX,
        &[
            ("xap:Rating=\"5\"", "xap:Rating=\"2\""),
            (
                "xmp:Label=\"Select\"",
                "xmp:Label=\"Select\"\n    xap:Label=\"Green\"\n    xap:MetadataDate=\"2027-01-02T03:04:05-05:00\"",
            ),
        ],
    );
    assert_eq!(output, expected);
}

/// Declaring `xmp` here would change what the existing `xmp:` names mean.
#[test]
fn never_rebinds_an_xmp_prefix_that_means_something_else() {
    let added = format!(
        r#"xmlns:xmp1="http://ns.adobe.com/xap/1.0/" xmp1:Rating="5" xmp1:MetadataDate="{NOW}""#
    );
    let foreign = packet(r#"<rdf:Description xmp:Rating="1"/>"#)
        .replace("http://ns.adobe.com/xap/1.0/", "http://example.com/other/");
    let output = applied(&foreign, &five());
    let rating = r#"xmp:Rating="1""#;
    assert_eq!(
        output,
        edited(&foreign, &[(rating, &format!("{rating} {added}"))])
    );

    let undeclared =
        packet(r#"<rdf:Description a="b"><xmp:Rating>1</xmp:Rating></rdf:Description>"#)
            .replace(r#" xmlns:xmp="http://ns.adobe.com/xap/1.0/""#, "");
    let output = applied(&undeclared, &five());
    assert_eq!(
        output,
        edited(&undeclared, &[(r#"a="b""#, &format!(r#"a="b" {added}"#))])
    );
}

/// Attributes need a prefix, so a default namespace cannot be reused for them.
#[test]
fn updates_elements_in_a_default_namespace() {
    check(
        r#"<rdf:Description xmp:MetadataDate=""><Rating xmlns="http://ns.adobe.com/xap/1.0/">1</Rating></rdf:Description>"#,
        &five(),
        &format!(
            r#"<rdf:Description xmp:MetadataDate="{NOW}"><Rating xmlns="http://ns.adobe.com/xap/1.0/">5</Rating></rdf:Description>"#
        ),
    );
}

#[test]
fn updates_every_copy_of_a_repeated_property() {
    check(
        r#"<rdf:Description xmp:Rating="1" xmp:MetadataDate="a"><xmp:Rating>2</xmp:Rating></rdf:Description><rdf:Description xmp:Rating="3"><xmp:MetadataDate>b</xmp:MetadataDate></rdf:Description>"#,
        &five(),
        &format!(
            r#"<rdf:Description xmp:Rating="5" xmp:MetadataDate="{NOW}"><xmp:Rating>5</xmp:Rating></rdf:Description><rdf:Description xmp:Rating="5"><xmp:MetadataDate>{NOW}</xmp:MetadataDate></rdf:Description>"#
        ),
    );
}

/// Such as the rating of another photo recorded in this one's history.
#[test]
fn leaves_nested_properties_alone() {
    let nested = r#"<a><rdf:Description xmp:Rating="1" xmp:MetadataDate="old"><xmp:Rating>2</xmp:Rating></rdf:Description></a>"#;
    check(
        &format!(
            r#"<rdf:Description xmp:Rating="3" xmp:MetadataDate="">{nested}</rdf:Description>"#
        ),
        &five(),
        &format!(
            r#"<rdf:Description xmp:Rating="5" xmp:MetadataDate="{NOW}">{nested}</rdf:Description>"#
        ),
    );
}

#[test]
fn updates_unusual_value_elements() {
    let body = |rating: &str| {
        format!(r#"<rdf:Description xmp:MetadataDate="{NOW}">{rating}</rdf:Description>"#)
    };
    for (from, to) in [
        ("<xmp:Rating/>", "<xmp:Rating>5</xmp:Rating>"),
        ("<xmp:Rating />", "<xmp:Rating >5</xmp:Rating>"),
        ("<xmp:Rating></xmp:Rating>", "<xmp:Rating>5</xmp:Rating>"),
        (
            "<xmp:Rating><![CDATA[3]]></xmp:Rating>",
            "<xmp:Rating>5</xmp:Rating>",
        ),
        (
            "<xmp:Rating>&#x33;<!-- kept --><![CDATA[]]></xmp:Rating >",
            "<xmp:Rating>5<!-- kept --></xmp:Rating >",
        ),
    ] {
        check(&body(from), &five(), &body(to));
    }
    let empty = body("<xmp:Label/>");
    check(&empty, &set_label(None), &empty);
}

#[test]
fn finds_values_behind_awkward_attributes() {
    check(
        r#"<rdf:Description a='/> xmp:Rating="1"' xmp:Rating = '2' b=">" xmp:MetadataDate=''/>"#,
        &five(),
        &format!(
            r#"<rdf:Description a='/> xmp:Rating="1"' xmp:Rating = '5' b=">" xmp:MetadataDate='{NOW}'/>"#
        ),
    );
}

#[test]
fn escapes_inserted_values() {
    let label = Label::Other("a<b> & \"c\" 'd'".to_owned());
    let escaped = "a&lt;b&gt; &amp; &quot;c&quot; &apos;d&apos;";
    check(
        &format!(
            r#"<rdf:Description xmp:Label='' xmp:MetadataDate="{NOW}"><xmp:Label/></rdf:Description>"#
        ),
        &set_label(Some(label)),
        &format!(
            r#"<rdf:Description xmp:Label='{escaped}' xmp:MetadataDate="{NOW}"><xmp:Label>{escaped}</xmp:Label></rdf:Description>"#
        ),
    );
}

#[test]
fn writes_ratings_and_labels_as_adobe_does() {
    for (rating, value) in [
        (Rating::Rejected, "-1"),
        (Rating::Stars(0), "0"),
        (Rating::Stars(4), "4"),
    ] {
        let output = applied(ATTRIBUTES, &rate(rating));
        assert!(output.contains(&format!("xmp:Rating=\"{value}\"")));
        assert_eq!(parse(output.as_bytes()).unwrap().rating, Some(rating));
    }
    for (label, value) in [
        (Label::Red, "Red"),
        (Label::Yellow, "Yellow"),
        (Label::Green, "Green"),
        (Label::Blue, "Blue"),
        (Label::Purple, "Purple"),
    ] {
        let output = applied(ATTRIBUTES, &set_label(Some(label.clone())));
        assert!(output.contains(&format!("xmp:Label=\"{value}\"")));
        assert_eq!(parse(output.as_bytes()).unwrap().label, Some(label));
    }
}

/// Without the empty value, a label embedded in the photo would reappear.
#[test]
fn clearing_a_label_writes_an_empty_value() {
    let before = packet("<rdf:Description/>");
    let data = parse(applied(&before, &set_label(None)).as_bytes()).unwrap();
    assert!(data.label_cleared);
    let data = parse(applied(ELEMENTS, &set_label(None)).as_bytes()).unwrap();
    assert!(data.label_cleared);
}

#[test]
fn keeps_crlf_line_endings() {
    let windows = ATTRIBUTES.replace('\n', "\r\n");
    let change = both(Rating::Stars(5), Some(Label::Red));
    let output = applied(&windows, &change);
    assert!(output.contains("xmp:Rating=\"5\"\r\n"));
    assert_eq!(output, applied(ATTRIBUTES, &change).replace('\n', "\r\n"));
}

#[test]
fn keeps_byte_order_marks_and_packet_padding() {
    let padded = format!(
        "\u{feff}{}",
        ATTRIBUTES.replace(
            "<?xpacket end",
            &format!("{}\n<?xpacket end", " ".repeat(99))
        )
    ) + "\0\0";
    let output = applied(&padded, &five());
    assert_eq!(
        without_allowed(&output, "xmp"),
        without_allowed(&padded, "xmp")
    );
    assert!(output.starts_with('\u{feff}'));
    assert!(output.contains("xmp:Rating=\"5\""));
    // The parser accepts a second mark, so it must not shift the edits.
    let twice = format!("\u{feff}{padded}");
    assert_eq!(applied(&twice, &five()), format!("\u{feff}{output}"));
}

#[test]
fn adds_a_description_if_there_is_none() {
    let description =
        format!(r#"<rdf:Description rdf:about="" xmp:Rating="5" xmp:MetadataDate="{NOW}"/>"#);
    check("", &five(), &description);
    check("\n ", &five(), &format!("{description}\n "));

    let closed = r#"<RDF xmlns="http://www.w3.org/1999/02/22-rdf-syntax-ns#"/>"#;
    assert_eq!(
        applied(closed, &five()),
        format!(
            r#"<RDF xmlns="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><Description about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5" xmp:MetadataDate="{NOW}"/></RDF>"#
        )
    );
}

#[test]
fn creates_a_packet_for_a_photo_without_a_sidecar() {
    let bytes = apply(
        None,
        &both(Rating::Stars(4), Some(Label::Yellow)),
        NOW,
        "R&W",
    )
    .unwrap();
    assert_eq!(
        parse(&bytes).unwrap(),
        XmpData {
            rating: Some(Rating::Stars(4)),
            label: Some(Label::Yellow),
            sidecar_for_extension: Some("R&W".to_owned()),
            ..XmpData::default()
        }
    );
    let expected = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
   photoshop:SidecarForExtension="R&amp;W"
   xmp:Rating="4"
   xmp:Label="Yellow"
   xmp:MetadataDate="{NOW}"/>
 </rdf:RDF>
</x:xmpmeta>
"#
    );
    assert_eq!(String::from_utf8(bytes).unwrap(), expected);
}

#[test]
fn an_empty_change_returns_the_input() {
    let nothing = Change {
        rating: None,
        label: None,
    };
    assert_eq!(applied(ATTRIBUTES, &nothing), ATTRIBUTES);
    check_refused("<x:xmpmeta", &nothing);
}

#[test]
fn refuses_what_parse_refuses() {
    for broken in [
        "",
        "not xml",
        &ATTRIBUTES[..ATTRIBUTES.len() / 2],
        &ATTRIBUTES.replace("</rdf:RDF>", "</rdf:Other>"),
        &format!("{ATTRIBUTES}trailing"),
        &ATTRIBUTES.replace("\"Green\"", "\"&unknown;\""),
    ] {
        check_refused(broken, &five());
    }
    let utf16: Vec<u8> = ATTRIBUTES
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(
        apply(Some(&utf16), &five(), NOW, "CR3"),
        Err(XmpError::Encoding)
    );
}

#[test]
fn refuses_a_document_without_rdf() {
    check_refused("<html/>", &five());
}

/// Replacing these would drop data that the reader does not understand.
#[test]
fn refuses_a_rating_that_is_not_a_simple_value() {
    for rating in [
        r#"<xmp:Rating xml:lang="fr">3</xmp:Rating>"#,
        r#"<xmp:Rating rdf:resource="x"/>"#,
        "<xmp:Rating><rdf:value>3</rdf:value></xmp:Rating>",
        "<xmp:Rating>3<rdf:value/></xmp:Rating>",
    ] {
        let body = format!("<rdf:Description>{rating}</rdf:Description>");
        check_unsupported(&packet(&body), &five());
        // It is no obstacle to a change that does not touch it.
        applied(&packet(&body), &set_label(None));
    }
}

#[test]
fn refuses_values_that_would_not_read_back() {
    for change in [
        rate(Rating::Stars(6)),
        set_label(Some(Label::Other(String::new()))),
        set_label(Some(Label::Other("Red".to_owned()))),
        set_label(Some(Label::Other(" spaces ".to_owned()))),
        set_label(Some(Label::Other("bell\u{7}".to_owned()))),
    ] {
        check_unsupported(ATTRIBUTES, &change);
    }
}

#[test]
fn refuses_a_label_with_outer_spaces_in_both_forms() {
    let change = set_label(Some(Label::Other("late ".to_owned())));
    for body in [
        r#"<rdf:Description xmp:Label="a"/>"#,
        "<rdf:Description><xmp:Label>a</xmp:Label></rdf:Description>",
    ] {
        check_unsupported(&packet(body), &change);
    }
}

/// Resolved, the reference makes `q` a second prefix of the XMP namespace.
/// Its rating would be missed and a second one added.
#[test]
fn refuses_references_in_namespace_declarations() {
    let body = r#"<rdf:Description xmlns:q="http://ns.adobe.com/xap/1.0&#x2f;" q:Rating="1"/>"#;
    check_unsupported(&packet(body), &five());
}

#[test]
fn refuses_another_declared_encoding() {
    let text = format!(r#"<?xml version="1.0" encoding="Latin1"?>{}"#, packet(""));
    assert_eq!(
        apply(Some(text.as_bytes()), &five(), NOW, "CR3"),
        Err(XmpError::Encoding)
    );
}

#[test]
fn refuses_a_date_that_would_not_read_back() {
    for now in ["", " ", " 2027"] {
        for existing in [None, Some(ATTRIBUTES.as_bytes()), Some(ELEMENTS.as_bytes())] {
            let result = apply(existing, &five(), now, "CR3");
            assert!(
                matches!(result, Err(XmpError::Unsupported(_))),
                "{result:?}"
            );
        }
    }
}

#[test]
fn follows_a_prefix_rebound_on_the_description() {
    const OTHER: &str = "http://example.com/other/";
    // Away from XMP: the rating there is not ours, and `xmp` is taken.
    let foreign = format!(r#"<rdf:Description xmlns:xmp="{OTHER}" xmp:Rating="1""#);
    check(
        &format!("{foreign}/>"),
        &five(),
        &format!(
            r#"{foreign} xmlns:xmp1="http://ns.adobe.com/xap/1.0/" xmp1:Rating="5" xmp1:MetadataDate="{NOW}"/>"#
        ),
    );
    // Back to XMP, from a root that binds it to something else.
    let body = |rating: &str, date: &str| {
        packet(&format!(
            r#"<rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="{rating}"{date}/>"#
        ))
        .replacen("http://ns.adobe.com/xap/1.0/", OTHER, 1)
    };
    assert_eq!(
        applied(&body("1", ""), &five()),
        body("5", &format!(r#" xmp:MetadataDate="{NOW}""#))
    );
}

#[test]
fn follows_a_prefix_rebound_on_a_value_element() {
    let foreign =
        r#"><xmp:Rating xmlns:xmp="http://example.com/other/">1</xmp:Rating></rdf:Description>"#;
    check(
        &format!("<rdf:Description{foreign}"),
        &five(),
        &format!(r#"<rdf:Description xmp:Rating="5" xmp:MetadataDate="{NOW}"{foreign}"#),
    );
    let body = |rating: &str, date: &str| {
        format!(
            r#"<rdf:Description xmlns:q="http://example.com/other/" q:Rating="2" xmp:MetadataDate="{date}"><q:Rating xmlns:q="http://ns.adobe.com/xap/1.0/">{rating}</q:Rating></rdf:Description>"#
        )
    };
    check(&body("1", "old"), &five(), &body("5", NOW));
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn keeps_every_other_byte_of_real_sidecars() {
    let folder = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES is not set");
    let mut checked = 0;
    for entry in std::fs::read_dir(Path::new(&folder)).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "xmp") {
            continue;
        }
        checked += 1;
        // Failures name the count only: the content is private.
        let original = std::fs::read_to_string(&path).unwrap();
        for change in [
            both(Rating::Stars(2), Some(Label::Purple)),
            both(Rating::Rejected, None),
        ] {
            let output = applied(&original, &change);
            assert!(
                without_allowed(&output, "xmp") == without_allowed(&original, "xmp"),
                "sidecar {checked} changed elsewhere"
            );
            for property in PROPERTIES {
                let count = output.matches(&format!("xmp:{property}=\"")).count();
                assert_eq!(count, 1, "sidecar {checked}: {property}");
            }
            let mut expected = parse(original.as_bytes()).unwrap();
            expected.rating = change.rating;
            expected.label = change.label.clone().flatten();
            expected.label_cleared = expected.label.is_none();
            assert!(
                parse(output.as_bytes()).unwrap() == expected,
                "sidecar {checked} reads differently"
            );
        }
    }
    assert!(checked > 0, "no .xmp files in CULLER_SAMPLES");
}
