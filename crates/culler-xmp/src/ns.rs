//! XML namespaces used by XMP. Names are matched by URI, never by prefix.

use quick_xml::name::ResolveResult;

pub(crate) const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub(crate) const XMP: &str = "http://ns.adobe.com/xap/1.0/";
pub(crate) const CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
pub(crate) const TIFF: &str = "http://ns.adobe.com/tiff/1.0/";
pub(crate) const DC: &str = "http://purl.org/dc/elements/1.1/";
pub(crate) const PHOTOSHOP: &str = "http://ns.adobe.com/photoshop/1.0/";
pub(crate) const EVENT: &str = "http://ns.adobe.com/xap/1.0/sType/ResourceEvent#";

/// Bound to the prefix `xml` in every document.
pub(crate) const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// The namespace URI of a resolved name, if its prefix is bound.
pub(crate) fn uri<'a>(resolved: &ResolveResult<'a>) -> Option<&'a str> {
    match resolved {
        ResolveResult::Bound(namespace) => Some(namespace.0),
        _ => None,
    }
}
