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
            orientation: Some(6),
            develop: None,
            sidecar_for_extension: Some("CR3".into()),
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
