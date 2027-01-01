use culler_xmp::{Crop, Develop, Label, Rating, XmpData, XmpError, merge, parse};

const ATTRIBUTES: &[u8] = include_bytes!("fixtures/attributes.xmp");
const ELEMENTS: &[u8] = include_bytes!("fixtures/elements.xmp");
const OTHER_PREFIX: &[u8] = include_bytes!("fixtures/other_prefix.xmp");
const DEVELOP: &[u8] = include_bytes!("fixtures/develop.xmp");

/// A sidecar with one top-level description holding `attributes` and `body`.
fn sidecar(attributes: &str, body: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    {attributes}>{body}</rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#
    )
}

fn read(attributes: &str, body: &str) -> XmpData {
    parse(sidecar(attributes, body).as_bytes()).unwrap()
}

fn develop(attributes: &str, body: &str) -> Develop {
    read(attributes, body).develop.unwrap()
}

#[test]
fn reads_the_attribute_form() {
    assert_eq!(
        parse(ATTRIBUTES).unwrap(),
        XmpData {
            rating: Some(Rating::Stars(3)),
            label: Some(Label::Green),
            label_cleared: false,
            orientation: Some(6),
            develop: None,
            sidecar_for_extension: Some("CR3".into()),
            keywords: Vec::new(),
            copyright: None,
            is_from_lightroom: false,
        }
    );
}

#[test]
fn reads_the_element_form() {
    let data = parse(ELEMENTS).unwrap();
    assert_eq!(data.rating, Some(Rating::Stars(4)));
    assert_eq!(data.label, Some(Label::Other("Client & Album".into())));
    assert_eq!(data.orientation, Some(8));
    assert_eq!(data.sidecar_for_extension.as_deref(), Some("NEF"));
    assert_eq!(data.develop.unwrap().number("Exposure2012"), Some(-1.25));
}

#[test]
fn matches_namespaces_by_uri_not_prefix() {
    let data = parse(OTHER_PREFIX).unwrap();
    assert_eq!(data.rating, Some(Rating::Stars(5)));
    assert_eq!(data.label, None);
}

#[test]
fn maps_ratings() {
    let rating = |value: &str| read(&format!(r#"xmp:Rating="{value}""#), "").rating;
    assert_eq!(rating("-1"), Some(Rating::Rejected));
    assert_eq!(rating("0"), Some(Rating::Stars(0)));
    assert_eq!(rating("7"), Some(Rating::Stars(5)));
    assert_eq!(rating("many"), None);
    assert_eq!(read("", "").rating, None);
}

#[test]
fn maps_labels() {
    let label = |value: &str| read(&format!(r#"xmp:Label="{value}""#), "").label;
    for (bridge, colour, expected) in [
        ("Select", "Red", Label::Red),
        ("Second", "Yellow", Label::Yellow),
        ("Approved", "Green", Label::Green),
        ("Review", "Blue", Label::Blue),
        ("To Do", "Purple", Label::Purple),
    ] {
        assert_eq!(label(bridge), Some(expected.clone()), "{bridge}");
        assert_eq!(label(colour), Some(expected), "{colour}");
    }
    assert_eq!(label("Keeper"), Some(Label::Other("Keeper".into())));
    assert_eq!(label(""), None);
}

#[test]
fn ignores_an_orientation_outside_exif_values() {
    assert_eq!(read(r#"tiff:Orientation="9""#, "").orientation, None);
    assert_eq!(read(r#"tiff:Orientation="0""#, "").orientation, None);
}

#[test]
fn reads_develop_settings() {
    let develop = parse(DEVELOP).unwrap().develop.unwrap();
    assert_eq!(develop.number("Exposure2012"), Some(0.70));
    assert_eq!(develop.number("Contrast2012"), Some(-12.0));
    assert_eq!(develop.number("WhiteBalance"), None);
    assert_eq!(develop.number("Missing"), None);
    assert_eq!(develop.fields["WhiteBalance"], "As Shot");
    assert_eq!(
        develop.crop,
        Some(Crop {
            left: 0.1,
            top: 0.2,
            right: 0.9,
            bottom: 0.8,
            angle: -1.5,
        })
    );
    assert_eq!(
        develop.curves["ToneCurvePV2012"],
        [(0.0, 0.0), (128.0, 140.0), (64.0, 56.0), (255.0, 255.0)]
    );
    assert_eq!(develop.look_name.as_deref(), Some("Invented Look"));
}

#[test]
fn ignores_settings_nested_in_a_look() {
    let develop = parse(DEVELOP).unwrap().develop.unwrap();
    assert_eq!(develop.fields["Exposure2012"], "+0.70");
    assert!(!develop.fields.contains_key("Clarity2012"));
    assert!(!develop.fields.contains_key("Name"));
    assert!(!develop.fields.contains_key("Look"));
    assert!(!develop.curves.contains_key("ToneCurvePV2012Red"));
    assert!(!develop.has_healing);
}

#[test]
fn has_no_crop_unless_has_crop_is_true() {
    let edges = r#"crs:Exposure2012="0" crs:CropLeft="0.1" crs:CropRight="0.9""#;
    assert_eq!(
        develop(&format!(r#"crs:HasCrop="False" {edges}"#), "").crop,
        None
    );
    assert_eq!(develop(edges, "").crop, None);
}

#[test]
fn detects_masks_and_healing() {
    let container =
        |name: &str, items: &str| format!("<crs:{name}><rdf:Seq>{items}</rdf:Seq></crs:{name}>");
    let item = r#"<rdf:li><rdf:Description crs:What="Correction"/></rdf:li>"#;
    for name in [
        "MaskGroupBasedCorrections",
        "GradientBasedCorrections",
        "CircularGradientBasedCorrections",
        "PaintBasedCorrections",
    ] {
        let found = develop("", &container(name, item));
        assert!(found.has_masks && !found.has_healing, "{name}");
        assert_eq!(read("", &container(name, "")).develop, None, "empty {name}");
    }
    for name in ["RetouchAreas", "RetouchInfo"] {
        let found = develop("", &container(name, item));
        assert!(found.has_healing && !found.has_masks, "{name}");
        assert_eq!(read("", &container(name, "")).develop, None, "empty {name}");
    }
}

const BOOKKEEPING: &str = r#"crs:RawFileName="IMG_0001.CR3" crs:Version="17.0"
    crs:ProcessVersion="15.4" crs:HasSettings="False" crs:HasCrop="False"
    crs:AlreadyApplied="False" crs:UUID="0123" crs:SupportsAmount="True"
    crs:CropTop="0" crs:CropConstrainToWarp="0""#;

#[test]
fn bookkeeping_alone_is_not_an_edit() {
    assert_eq!(read(BOOKKEEPING, "").develop, None);
    assert_eq!(read("", "<crs:RetouchInfo/>").develop, None);
}

#[test]
fn merging_bookkeeping_keeps_embedded_edits() {
    let merged = merge(
        Some(read(BOOKKEEPING, "")),
        Some(read(r#"crs:Exposure2012="+1.00""#, "")),
    );
    assert_eq!(merged.develop.unwrap().number("Exposure2012"), Some(1.0));
}

#[test]
fn a_zero_adjustment_is_a_deliberate_edit() {
    let attributes = format!(r#"{BOOKKEEPING} crs:Exposure2012="0.00""#);
    let found = develop(&attributes, "");
    assert_eq!(found.number("Exposure2012"), Some(0.0));
    assert_eq!(found.fields["ProcessVersion"], "15.4");
}

#[test]
fn a_crop_alone_is_an_edit() {
    let found = develop(r#"crs:HasCrop="True" crs:CropLeft="0.25""#, "");
    assert_eq!(found.crop.unwrap().left, 0.25);
}

#[test]
fn accepts_a_utf8_bom_and_packet_padding() {
    let mut bytes = b"\xEF\xBB\xBF".to_vec();
    bytes.extend_from_slice(ATTRIBUTES);
    bytes.extend_from_slice(b"   \0\0");
    assert_eq!(parse(&bytes), parse(ATTRIBUTES));
}

#[test]
fn rejects_utf16() {
    let text = sidecar(r#"xmp:Rating="2""#, "");
    let little: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let big: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let with_bom = [b"\xFF\xFE".as_slice(), &little].concat();
    for bytes in [little, big, with_bom] {
        assert_eq!(parse(&bytes), Err(XmpError::Encoding));
    }
}

#[test]
fn rejects_truncated_and_broken_xml() {
    let whole = sidecar(r#"xmp:Rating="2""#, "<xmp:Label>Red</xmp:Label>");
    let cuts = ["<x:xmpmeta", "xmp:Rating=", "<xmp:Label>Re", "</rdf:RDF>"];
    for cut in cuts {
        let end = whole.find(cut).unwrap() + cut.len() - 1;
        let result = parse(&whole.as_bytes()[..end]);
        assert!(
            matches!(result, Err(XmpError::Malformed(_))),
            "{cut}: {result:?}"
        );
    }
    let deep = "<a>".repeat(100_000) + &"</a>".repeat(100_000);
    for text in ["", "not xml", "<a></b>", deep.as_str()] {
        assert!(matches!(
            parse(text.as_bytes()),
            Err(XmpError::Malformed(_))
        ));
    }
}

#[test]
fn merging_keeps_a_sidecar_rating_and_embedded_edits() {
    let merged = merge(
        Some(read(r#"xmp:Rating="5""#, "")),
        Some(read(
            r#"xmp:Rating="1" xmp:Label="Red" tiff:Orientation="3" crs:Exposure2012="+1.00""#,
            "",
        )),
    );
    assert_eq!(merged.rating, Some(Rating::Stars(5)));
    assert_eq!(merged.label, Some(Label::Red));
    assert_eq!(merged.orientation, Some(3));
    assert_eq!(merged.develop.unwrap().number("Exposure2012"), Some(1.0));
}

#[test]
fn merging_takes_develop_settings_as_one_field() {
    let merged = merge(
        Some(read(r#"crs:Exposure2012="+2.00""#, "")),
        Some(read(r#"crs:Contrast2012="+10""#, "")),
    );
    let develop = merged.develop.unwrap();
    assert_eq!(develop.number("Exposure2012"), Some(2.0));
    assert_eq!(develop.number("Contrast2012"), None);
    assert_eq!(merge(None, None), XmpData::default());
}

#[test]
fn already_applied_settings_are_not_pending_edits() {
    for value in ["True", "true"] {
        let attributes = format!(r#"crs:AlreadyApplied="{value}" crs:Exposure2012="+1.00""#);
        assert_eq!(read(&attributes, "").develop, None, "{value}");
        let body = format!(
            "<crs:AlreadyApplied>{value}</crs:AlreadyApplied><crs:Exposure2012>1</crs:Exposure2012>"
        );
        assert_eq!(read("", &body).develop, None, "element {value}");
    }
    let pending = develop(r#"crs:AlreadyApplied="False" crs:Exposure2012="+1.00""#, "");
    assert_eq!(pending.number("Exposure2012"), Some(1.0));
}

#[test]
fn an_empty_label_is_cleared() {
    for data in [
        read(r#"xmp:Label="""#, ""),
        read("", "<xmp:Label></xmp:Label>"),
        read("", "<xmp:Label/>"),
    ] {
        assert_eq!((data.label, data.label_cleared), (None, true));
    }
    assert!(!read("", "").label_cleared);
    assert!(!read(r#"xmp:Label="Red""#, "").label_cleared);
}

#[test]
fn merging_labels() {
    let embedded = || Some(read(r#"xmp:Label="Red""#, ""));
    let label = |attributes: &str| {
        let merged = merge(Some(read(attributes, "")), embedded());
        (merged.label, merged.label_cleared)
    };
    assert_eq!(label(r#"xmp:Label="""#), (None, true));
    assert_eq!(label(""), (Some(Label::Red), false));
    assert_eq!(label(r#"xmp:Label="Blue""#), (Some(Label::Blue), false));
}

#[test]
fn rejects_content_outside_the_root_element() {
    let whole = sidecar("", "");
    for extra in [
        "<a/>",
        "<a></a>",
        "junk",
        "&amp;",
        "<![CDATA[x]]>",
        whole.as_str(),
    ] {
        let result = parse(format!("{whole}{extra}").as_bytes());
        assert!(
            matches!(result, Err(XmpError::Malformed(_))),
            "{extra}: {result:?}"
        );
    }
    let allowed = format!("{whole} \r\n\t<!-- c --><?xpacket end=\"w\"?>\n\0\0");
    assert!(parse(allowed.as_bytes()).is_ok());
}

#[test]
fn rejects_an_empty_or_unreadable_crop() {
    let crop = |edges: &str| {
        let attributes = format!(r#"crs:Exposure2012="0" crs:HasCrop="True" {edges}"#);
        develop(&attributes, "").crop
    };
    for edges in [
        r#"crs:CropLeft="0.5" crs:CropRight="0.5""#,
        r#"crs:CropLeft="0.9" crs:CropRight="0.1""#,
        r#"crs:CropTop="0.5" crs:CropBottom="0.5""#,
        r#"crs:CropTop="0.9" crs:CropBottom="0.1""#,
        r#"crs:CropLeft="wide""#,
        r#"crs:CropTop="NaN""#,
        r#"crs:CropRight="inf""#,
        r#"crs:CropBottom="""#,
    ] {
        assert_eq!(crop(edges), None, "{edges}");
    }
    let outside = crop(r#"crs:CropLeft="-0.001" crs:CropRight="1.001""#).unwrap();
    assert_eq!((outside.left, outside.right), (-0.001, 1.001));
}

#[test]
fn ignores_non_finite_numbers() {
    for value in ["NaN", "inf", "-inf"] {
        let attributes = format!(r#"xmp:Rating="{value}" crs:Exposure2012="{value}""#);
        let curve = format!(
            "<crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li>\
             <rdf:li>255, {value}</rdf:li></rdf:Seq></crs:ToneCurvePV2012>"
        );
        let data = read(&attributes, &curve);
        assert_eq!(data.rating, None, "{value}");
        let found = data.develop.unwrap();
        assert_eq!(found.number("Exposure2012"), None, "{value}");
        assert!(found.curves.is_empty(), "{value}");
    }
}

#[test]
fn reads_every_top_level_description() {
    let text = sidecar(r#"xmp:Rating="2" crs:Exposure2012="+1.00""#, "").replace(
        "</rdf:RDF>",
        r#"<rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    xmp:Label="Red" crs:Contrast2012="+5"/></rdf:RDF>"#,
    );
    let data = parse(text.as_bytes()).unwrap();
    assert_eq!(data.rating, Some(Rating::Stars(2)));
    assert_eq!(data.label, Some(Label::Red));
    let found = data.develop.unwrap();
    assert_eq!(found.number("Exposure2012"), Some(1.0));
    assert_eq!(found.number("Contrast2012"), Some(5.0));
}

#[test]
fn decodes_entities_in_attribute_values() {
    let data = read(r#"xmp:Label="Tom &amp; &quot;J&#x41;&#66;&quot;""#, "");
    assert_eq!(data.label, Some(Label::Other("Tom & \"JAB\"".into())));
}

#[test]
fn refuses_another_declared_encoding() {
    let declared = |declaration: &str| {
        let text = declaration.to_owned() + &sidecar(r#"xmp:Rating="2""#, "");
        parse(text.as_bytes()).map(|data| data.rating)
    };
    for name in ["ISO-8859-1", "windows-1252", "UTF-16", "latin1", ""] {
        let result = declared(&format!(r#"<?xml version="1.0" encoding="{name}"?>"#));
        assert_eq!(result, Err(XmpError::Encoding), "{name}");
    }
    for declaration in [
        r#"<?xml version="1.0"?>"#,
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        "<?xml version='1.0' encoding='utf-8' standalone='yes'?>\n",
        r#"<?xml version="1.0" encoding="us-ascii"?>"#,
        "\u{feff}<?xml version=\"1.0\" encoding=\"Us-Ascii\"?>",
    ] {
        assert_eq!(
            declared(declaration),
            Ok(Some(Rating::Stars(2))),
            "{declaration}"
        );
    }
}

/// The parser compares namespaces unresolved, so it would miss these.
#[test]
fn refuses_references_in_namespace_declarations() {
    for declaration in [
        r#"xmlns:q="http://ns.adobe.com/xap/1.0&#x2f;""#,
        r#"xmlns:q="http://example.com/?a&amp;b""#,
        r#"xmlns="a&amp;b""#,
    ] {
        for text in [
            sidecar(declaration, ""),
            sidecar("", &format!("<a><b {declaration}/></a>")),
        ] {
            let result = parse(text.as_bytes());
            assert!(
                matches!(result, Err(XmpError::Unsupported(_))),
                "{result:?}"
            );
        }
    }
}

#[test]
fn ignores_spaces_around_a_label_in_both_forms() {
    for (text, expected) in [
        (" Red ", (Some(Label::Red), false)),
        (
            "\tMy label\n",
            (Some(Label::Other("My label".to_owned())), false),
        ),
        ("  ", (None, true)),
    ] {
        for data in [
            read(&format!("xmp:Label=\"{text}\""), ""),
            read("", &format!("<xmp:Label>{text}</xmp:Label>")),
        ] {
            assert_eq!((data.label, data.label_cleared), expected);
        }
    }
}

/// One Point Color swatch as Lightroom writes it, with `first` as its first
/// value. All -1 is the placeholder it writes when there is none.
fn swatch(first: &str) -> String {
    format!("<rdf:li>{first}{}</rdf:li>", ", -1.000000".repeat(18))
}

fn point_colors(items: &str) -> String {
    format!("<crs:PointColors><rdf:Seq>{items}</rdf:Seq></crs:PointColors>")
}

#[test]
fn detects_point_color_adjustments() {
    let unused = swatch("-1.000000");
    for items in [String::new(), unused.clone(), unused.repeat(2)] {
        let body = point_colors(&items);
        assert_eq!(read("", &body).develop, None, "{items}");
        let edited = develop(r#"crs:Exposure2012="0""#, &body);
        assert!(!edited.has_point_color, "{items}");
    }
    // Each flag is enough to make the settings an edit.
    for items in [swatch("3.141593"), unused + &swatch("0.000000")] {
        let found = develop("", &point_colors(&items));
        assert!(found.has_point_color && !found.has_ai, "{items}");
    }
}

#[test]
fn detects_an_active_lens_blur() {
    let forms = |active: &str| {
        [
            format!(r#"<crs:LensBlur crs:Version="1" {active}/>"#),
            format!(r#"<crs:LensBlur><rdf:Description crs:Version="1" {active}/></crs:LensBlur>"#),
        ]
    };
    for active in [r#"crs:Active="true""#, ""] {
        for body in forms(active) {
            let found = develop("", &body);
            assert!(found.has_ai && !found.has_point_color, "{body}");
        }
    }
    for body in forms(r#"crs:Active="False""#) {
        assert_eq!(read("", &body).develop, None, "{body}");
    }
    let element = r#"<crs:LensBlur rdf:parseType="Resource">
        <crs:Active>false</crs:Active></crs:LensBlur>"#;
    assert_eq!(read("", element).develop, None);
}

#[test]
fn baked_in_enhancements_are_not_pending_ai_edits() {
    for name in ["Denoise", "Details", "SuperResolution"] {
        let attributes = format!(r#"crs:Enhance{name}AlreadyApplied="true""#);
        let found = read(&attributes, "").develop.unwrap_or_default();
        assert!(!found.has_ai, "{name}");
    }
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn sample_sidecars_use_neither_point_color_nor_ai() {
    let folder = std::env::var("CULLER_SAMPLES").expect("CULLER_SAMPLES must be set");
    let mut blocks = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "xmp") {
            continue;
        }
        let data = parse(&std::fs::read(&path).unwrap()).unwrap();
        let found = data.develop.unwrap();
        assert!(!found.has_point_color && !found.has_ai);
        blocks += 1;
    }
    assert_eq!(blocks, 11);
}

const HISTORY: &str = r#"<xmpMM:History xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
    xmlns:stEvt="http://ns.adobe.com/xap/1.0/sType/ResourceEvent#"><rdf:Seq>"#;

#[test]
fn knows_the_photos_that_have_been_in_lightroom() {
    let is_from = |attributes: &str, body: &str| read(attributes, body).is_from_lightroom;
    let history = |items: &str| format!("{HISTORY}{items}</rdf:Seq></xmpMM:History>");
    let lightroom = "Adobe Photoshop Lightroom Classic 16.0.1 (Macintosh)";
    let other = "Adobe Photoshop Camera Raw 17.0 (Macintosh)";
    for (agent, expected) in [(lightroom, true), (other, false)] {
        let attribute = format!(
            r#"<rdf:li stEvt:action="derived"/><rdf:li stEvt:action="saved" stEvt:softwareAgent="{agent}"/>"#
        );
        let element = format!(
            r#"<rdf:li rdf:parseType="Resource"><stEvt:softwareAgent>{agent}</stEvt:softwareAgent></rdf:li>"#
        );
        assert_eq!(is_from("", &history(&attribute)), expected, "{agent}");
        assert_eq!(is_from("", &history(&element)), expected, "{agent}");
        let tool = format!(r#"xmp:CreatorTool="{agent}""#);
        assert_eq!(is_from(&tool, ""), expected, "{agent}");
        let tool = format!("<xmp:CreatorTool>{agent}</xmp:CreatorTool>");
        assert_eq!(is_from("", &tool), expected, "{agent}");
    }
    let keyword = "<dc:subject xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><rdf:Bag>\
                   <rdf:li>Lightroom</rdf:li></rdf:Bag></dc:subject>";
    assert!(!is_from("", keyword), "a word elsewhere says nothing");
}

#[test]
fn a_photo_that_lightroom_exported_need_not_be_in_its_catalog() {
    let from_lightroom = || XmpData {
        is_from_lightroom: true,
        ..XmpData::default()
    };
    let is_from = |sidecar, embedded| merge(sidecar, embedded).is_from_lightroom;
    assert!(is_from(Some(from_lightroom()), None));
    assert!(is_from(Some(from_lightroom()), Some(XmpData::default())));
    assert!(!is_from(None, Some(from_lightroom())));
    assert!(!is_from(Some(XmpData::default()), Some(from_lightroom())));
}
