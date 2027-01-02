//! Walking HID report descriptors, to tell apart nodes that share a vid/pid.
//!
//! What each driver looks for:
//!
//! ```text
//! hidpp20    page 0xFF00 and report 0x10 (0xFF43 and 0x11 over Bluetooth LE)
//! c18        page 0xFF00, no report IDs
//! razer      page 0xFF00, no report IDs, a 90-byte Feature
//! aerox      0xFFC0 as the first page, no report IDs
//! keychron   page 0xFFC1 and report 0xB3
//! ```
//!
//! Observed:
//!
//! ```text
//! C-18  iface 0   pages 0x01 0x09 0x0c             reports none
//! C-18  iface 1   pages 0x01 0x07 0x0c 0xff01      reports 1 2 3 6
//! C-18  iface 2   pages 0xff00                     reports none
//! G502  iface 0   pages 0x01 0x09 0x0c             reports none
//! G502  iface 1   pages 0x01 0x07 0x0c 0xff00      reports 1 3 4 0x10 0x11
//! ```
//!
//! The G502 also has `0xFF00`, so for the C-18 it's the missing report IDs
//! that count. The C-18's `0xFF01` means pages must match exactly.
//!
//! A walker, not a byte search: data bytes can look like item headers. The
//! test helpers stay naive byte searches on purpose, as an independent check.
//!
//! ```text
//! prefix byte: bits 0..=1 bSize (0, 1, 2, 3)   bits 2..=3 bType   bits 4..=7 bTag
//! ```
//!
//! Then `bSize` data bytes, little-endian. Misread one length and the rest is garbage.

use std::collections::BTreeMap;

use crate::error::{Error, Result};

/// `bSize` 3 means four bytes. The easiest way to desync a walk.
const SIZE_OF_LONG_FORM: usize = 4;

/// Long item: `FE <len> <tag> <data..>`. Rare, but miss it and the walk desyncs.
const LONG_ITEM_PREFIX: u8 = 0xFE;

/// `bType` values.
const TYPE_MAIN: u8 = 0;
const TYPE_GLOBAL: u8 = 1;

/// Global `bTag` for Usage Page.
const TAG_USAGE_PAGE: u8 = 0x0;
/// Global `bTag` for Report ID.
const TAG_REPORT_ID: u8 = 0x8;
const TAG_FEATURE: u8 = 0xB;
const TAG_REPORT_SIZE: u8 = 0x7;
const TAG_REPORT_COUNT: u8 = 0x9;
const TAG_PUSH: u8 = 0xA;
const TAG_POP: u8 = 0xB;

/// One item from a report descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Item {
    /// `bType`: 0 Main, 1 Global, 2 Local, 3 Reserved.
    item_type: u8,
    /// `bTag`, 0..=15.
    tag: u8,
    /// Little-endian, zero-extended. 0 for a long item, whose data is skipped.
    value: u32,
}

/// A truncated item is an error, not a panic: a broken device can send one.
/// Check for `0xFE` first; otherwise it parses as a 2-byte Reserved item.
fn walk(bytes: &[u8]) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == LONG_ITEM_PREFIX {
            let header = bytes.get(i + 1..i + 3).ok_or_else(|| {
                Error::invalid(
                    "report descriptor",
                    format!("long item at offset {i} ends before its size and tag"),
                )
            })?;

            let data_size = usize::from(header[0]);
            let tag = header[1];
            let end = i + 3 + data_size;

            if end > bytes.len() {
                return Err(Error::invalid(
                    "report descriptor",
                    format!(
                        "long item at offset {i} claims {data_size} data bytes. {} remain",
                        bytes.len() - i - 3
                    ),
                ));
            }

            items.push(Item {
                item_type: 3,
                tag,
                value: 0,
            });
            i = end;
            continue;
        }
        let prefix = bytes[i];
        let size_field = prefix & 0x03;
        let item_type = (prefix >> 2) & 0x03;
        let tag = (prefix >> 4) & 0x0F;

        let n = if size_field == 3 {
            SIZE_OF_LONG_FORM
        } else {
            usize::from(size_field)
        };

        let data = bytes.get(i + 1..i + 1 + n).ok_or_else(|| {
            Error::invalid(
                "report descriptor",
                format!(
                    "item at offset {i} claims {n} data byte, {} remain",
                    bytes.len() - i - 1
                ),
            )
        })?;

        let mut buf = [0u8; SIZE_OF_LONG_FORM];
        buf[..n].copy_from_slice(data);
        let value = u32::from_le_bytes(buf);

        items.push(Item {
            item_type,
            tag,
            value,
        });
        i += 1 + n;
    }

    Ok(items)
}

/// Pages, report IDs and Feature lengths. Everything else is walked past.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportDescriptor {
    /// In declaration order, deduplicated. The first one is libratbag's `usage_page(0)`.
    usage_pages: Vec<u16>,
    /// Ascending, deduplicated. Empty means unnumbered, which is what marks the C-18's config node.
    report_ids: Vec<u8>,
    feature: BTreeMap<u8, u64>,
}

impl ReportDescriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let items = walk(bytes)?;
        let mut usage_pages = Vec::new();
        let mut report_ids = Vec::new();
        let mut feature_bits: BTreeMap<u8, u64> = BTreeMap::new();
        let mut size: u32 = 0;
        let mut count: u32 = 0;
        let mut id: u8 = 0;
        let mut stack: Vec<(u32, u32, u8)> = Vec::new();
        for item in &items {
            if item.item_type == TYPE_GLOBAL && item.tag == TAG_USAGE_PAGE {
                let page = item.value as u16;
                if !usage_pages.contains(&page) {
                    usage_pages.push(page);
                }
            }
            if item.item_type == TYPE_GLOBAL && item.tag == TAG_REPORT_ID {
                let report = u8::try_from(item.value).map_err(|_| {
                    Error::invalid(
                        "report descriptor",
                        format!("report id {} does not fir a byte", item.value),
                    )
                })?;
                report_ids.push(report);
                id = report;
            }
            match (item.item_type, item.tag) {
                (TYPE_GLOBAL, TAG_REPORT_SIZE) => size = item.value,
                (TYPE_GLOBAL, TAG_REPORT_COUNT) => count = item.value,
                (TYPE_GLOBAL, TAG_PUSH) => stack.push((size, count, id)),
                (TYPE_GLOBAL, TAG_POP) => {
                    (size, count, id) = stack.pop().ok_or_else(|| {
                        Error::invalid("report descriptor", "pop with nothing pushed")
                    })?;
                }
                (TYPE_MAIN, TAG_FEATURE) => {
                    *feature_bits.entry(id).or_insert(0) += u64::from(size) * u64::from(count);
                }
                _ => {}
            }
        }
        report_ids.sort_unstable();
        report_ids.dedup();
        Ok(Self {
            usage_pages,
            report_ids,
            feature: feature_bits,
        })
    }

    /// Bytes in Feature report `report_id`, from its size and count items.
    /// Report ID 0 for an unnumbered descriptor. `None` if it has no Feature.
    pub fn feature_len(&self, report_id: u8) -> Option<usize> {
        self.feature
            .get(&report_id)
            .map(|bits| bits.div_ceil(8) as usize)
    }

    pub fn usage_pages(&self) -> &[u16] {
        &self.usage_pages
    }

    pub fn report_ids(&self) -> &[u8] {
        &self.report_ids
    }

    /// Exact match, since the C-18 has both `0xFF01` and `0xFF00`.
    pub fn has_usage_page(&self, page: u16) -> bool {
        self.usage_pages.contains(&page)
    }

    pub fn has_report(&self, id: u8) -> bool {
        self.report_ids.contains(&id)
    }

    /// No report IDs. The kernel then strips byte 0 of a write when it's zero,
    /// which is why the C-18's two transports treat byte 0 oppositely.
    pub fn is_unnumbered(&self) -> bool {
        self.report_ids.is_empty()
    }
}

/// Unit tests live in `tests/unit/`.
#[cfg(test)]
#[path = "../tests/unit/descriptor.rs"]
mod tests;
