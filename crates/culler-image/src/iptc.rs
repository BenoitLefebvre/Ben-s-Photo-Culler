//! Keywords in IPTC blocks, which older programs write instead of XMP.

/// The number of the IPTC block among Photoshop's resources.
pub(crate) const RESOURCE: u64 = 1028;

fn number(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |n, &b| n << 8 | usize::from(b))
}

/// The IPTC block among the Photoshop resources of a JPEG.
pub(crate) fn in_resources(mut rest: &[u8]) -> Option<&[u8]> {
    // Every round uses up some of `rest`.
    loop {
        // A mark, the kind, and a name padded to an even length.
        let (start, after) = rest.split_at_checked(7)?;
        if !start.starts_with(b"8BIM") {
            return None;
        }
        let after = after.get(usize::from(start[6] | 1)..)?;
        let (len, after) = after.split_at_checked(4)?;
        let len = number(len);
        if number(&start[4..6]) as u64 == RESOURCE {
            return after.get(..len);
        }
        rest = after.get(len.checked_next_multiple_of(2)?..)?;
    }
}

/// The keywords in an IPTC block, up to the first damage.
pub(crate) fn keywords(mut rest: &[u8]) -> Vec<String> {
    let sets = std::iter::from_fn(|| {
        let (set, after) = data_set(rest)?;
        rest = after;
        Some(set)
    });
    let keywords = sets.filter(|set| (set.record, set.number) == (2, 25));
    culler_xmp::keyword_list(keywords.map(|set| text(set.value)))
}

struct DataSet<'a> {
    record: u8,
    number: u8,
    value: &'a [u8],
}

/// The first data set, and what follows it.
fn data_set(bytes: &[u8]) -> Option<(DataSet<'_>, &[u8])> {
    let (&[0x1C, record, number, high, low], after) = bytes.split_first_chunk()? else {
        return None;
    };
    let len = self::number(&[high, low]);
    let (len, after) = if len & 0x8000 == 0 {
        (len, after)
    } else {
        // Long values: this is the length of their length.
        let (long, after) = after.split_at_checked(len & 0x7FFF)?;
        (long.len() <= 4).then(|| (self::number(long), after))?
    };
    let (value, after) = after.split_at_checked(len)?;
    let set = DataSet {
        record,
        number,
        value,
    };
    Some((set, after))
}

/// Files rarely say how their text is encoded. Text that is valid UTF-8 is
/// hardly ever anything else.
pub(crate) fn text(value: &[u8]) -> String {
    match std::str::from_utf8(value) {
        Ok(text) => text.to_owned(),
        Err(_) => value.iter().map(|&b| char::from(b)).collect(),
    }
}
