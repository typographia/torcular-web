//! Hint-driven byte-range planning for the streaming loader.
//!
//! A linearized PDF (ISO 32000-1 Annex F) declares the byte ranges its first
//! page needs.  [`plan_ranges`] turns that hint into a fetch order for
//! [`crate::PdfLoader`]; when the buffer carries no usable hint stream it
//! falls back to the plain missing-range computation the loader used before.
//! The helper has no wasm types, so it is unit-tested natively.

use torcular_syntax::linearization;

/// Byte ranges to fetch first, in the order to fetch them.  Half-open
/// `(start, end)` pairs, clamped to the declared length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangePlan {
    /// Ranges not yet received, first page first; at most `count` entries.
    pub priority: Vec<(u64, u64)>,
    /// True only when the bytes parse as linearized and carry a non-empty
    /// hint table.  When false, `priority` is the plain missing-range list.
    pub hinted: bool,
}

/// Plans the next ranges to fetch.
///
/// `bytes` is the buffer assembled so far (gaps zero-filled), `total_len` the
/// declared or observed file length, `received` the delivered half-open
/// ranges (any order) and `count` the maximum number of ranges to return.
/// Never panics on corrupt input: ranges past `total_len` are truncated or
/// skipped, and empty input yields an empty plan.
pub fn plan_ranges(
    bytes: &[u8],
    total_len: u64,
    received: &[(u64, u64)],
    count: usize,
) -> RangePlan {
    if total_len == 0 {
        return RangePlan {
            priority: Vec::new(),
            hinted: false,
        };
    }

    let received = normalize_received(total_len, received);

    if let Some(linearized) = linearization(bytes) {
        let hints = linearized.needed_ranges();
        if !hints.is_empty() {
            let mut priority = Vec::new();
            'hints: for (hint_start, hint_end) in hints {
                let start = hint_start.min(total_len);
                let end = hint_end.min(total_len);
                if start >= end {
                    continue;
                }
                for gap in subtract_received(start, end, &received) {
                    priority.push(gap);
                    if priority.len() >= count {
                        break 'hints;
                    }
                }
            }
            priority.truncate(count);
            return RangePlan {
                priority,
                hinted: true,
            };
        }
    }

    RangePlan {
        priority: missing_ranges(total_len, &received, count),
        hinted: false,
    }
}

/// Sorted, merged, non-overlapping received ranges clamped to `total_len`.
fn normalize_received(total_len: u64, received: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = received
        .iter()
        .filter_map(|&(start, end)| {
            let start = start.min(total_len);
            let end = end.min(total_len);
            (start < end).then_some((start, end))
        })
        .collect();
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some((_, last_end)) if start <= *last_end => {
                *last_end = (*last_end).max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// The plain missing-range list the loader asked for before hints: the gaps
/// in `[0, total_len)` not covered by `received`, capped to `count`.
fn missing_ranges(total_len: u64, received: &[(u64, u64)], count: usize) -> Vec<(u64, u64)> {
    let mut missing = Vec::new();
    let mut position = 0u64;
    for &(start, end) in received {
        if start > position && missing.len() < count {
            missing.push((position, start));
        }
        position = position.max(end);
        if position >= total_len {
            break;
        }
    }
    if position < total_len && missing.len() < count {
        missing.push((position, total_len));
    }
    missing.truncate(count);
    missing
}

/// Splits `[start, end)` into the parts `received` does not cover.
fn subtract_received(
    start: u64,
    end: u64,
    received: &[(u64, u64)],
) -> impl Iterator<Item = (u64, u64)> {
    let mut gaps = Vec::new();
    let mut cursor = start;
    for &(covered_start, covered_end) in received {
        if covered_end <= cursor {
            continue;
        }
        if covered_start >= end {
            break;
        }
        if covered_start > cursor {
            gaps.push((cursor, covered_start.min(end)));
        }
        cursor = cursor.max(covered_end);
        if cursor >= end {
            break;
        }
    }
    if cursor < end {
        gaps.push((cursor, end));
    }
    gaps.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_lin(
        length: u64,
        hint_offset: u64,
        hint_length: u64,
        first_object: u64,
        first_page_end: u64,
        page_count: u32,
        main_xref: u64,
    ) -> Vec<u8> {
        format!(
            "1 0 obj\n<< /Linearized 1 /L {length:010} /H [{hint_offset:010} {hint_length:010}] \
/O {first_object:010} /E {first_page_end:010} /N {page_count:02} /T {main_xref:010} >>\nendobj\n"
        )
        .into_bytes()
    }

    fn build_prefix(page_count: u32) -> (Vec<u8>, u64, u64, u64) {
        let mut prefix = Vec::new();
        prefix.extend_from_slice(b"%PDF-1.7\n");
        prefix.extend_from_slice(&build_lin(0, 0, 0, 0, 0, page_count, 0));
        prefix.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
        let page_object_offset = prefix.len() as u64;
        prefix.extend_from_slice(b"5 0 obj\n<< /Type /Page >>\nendobj\n");
        prefix.extend_from_slice(b"6 0 obj\n<< /Length 0 >>\nstream\nendstream\nendobj\n");
        let first_page_end = prefix.len() as u64;
        prefix.extend_from_slice(b"rest\n");
        let hint_offset = prefix.len() as u64;
        (prefix, page_object_offset, first_page_end, hint_offset)
    }

    struct BitWriter {
        bytes: Vec<u8>,
        bit: usize,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                bit: 0,
            }
        }

        fn put(&mut self, value: u64, width: u32) {
            if width > 64 {
                for _ in 0..width {
                    self.put_bit(0);
                }
                return;
            }
            for shift in (0..width).rev() {
                self.put_bit(((value >> shift) & 1) as u8);
            }
        }

        fn put_bit(&mut self, bit: u8) {
            if self.bit % 8 == 0 {
                self.bytes.push(0);
            }
            let index = self.bytes.len() - 1;
            let shift = 7 - (self.bit % 8);
            self.bytes[index] |= bit << shift;
            self.bit += 1;
        }

        fn align(&mut self) {
            let rem = self.bit % 8;
            if rem != 0 {
                self.bit += 8 - rem;
            }
        }
    }

    const SHARED_GROUP_LENGTH: u64 = 40;

    fn make_hint_content(first_object_location: u64, shared_location_raw: u64) -> (Vec<u8>, usize) {
        let mut writer = BitWriter::new();
        writer.put(3, 32);
        writer.put(first_object_location, 32);
        writer.put(2, 16);
        writer.put(100, 32);
        writer.put(4, 16);
        writer.put(0, 96);
        writer.put(2, 16);
        writer.put(4, 16);
        writer.put(0, 16);
        writer.put(1, 16);
        writer.put(0, 2);
        writer.align();
        writer.put(5, 4);
        writer.align();
        writer.put(1, 2);
        writer.align();
        writer.put(0, 4);
        writer.align();
        let shared_offset = writer.bytes.len();
        writer.put(20, 32);
        writer.put(shared_location_raw, 32);
        writer.put(0, 32);
        writer.put(1, 32);
        writer.put(0, 16);
        writer.put(SHARED_GROUP_LENGTH, 32);
        writer.put(4, 16);
        writer.put(0, 4);
        writer.align();
        writer.put(0, 1);
        writer.align();
        (writer.bytes, shared_offset)
    }

    fn assemble(
        prefix: Vec<u8>,
        first_page_end: u64,
        content: &[u8],
        shared_offset: usize,
        page_count: u32,
    ) -> Vec<u8> {
        let header_length = b"%PDF-1.7\n".len();
        let placeholder_length = build_lin(0, 0, 0, 0, 0, page_count, 0).len();
        let hint_offset = prefix.len() as u64;

        let mut hint_object = Vec::new();
        hint_object.extend_from_slice(
            format!(
                "2 0 obj\n<< /Length {} /S {} >>\nstream\n",
                content.len(),
                shared_offset
            )
            .as_bytes(),
        );
        hint_object.extend_from_slice(content);
        hint_object.extend_from_slice(b"\nendstream\nendobj\n");
        let hint_length = hint_object.len() as u64;

        let mut bytes = prefix;
        bytes.extend_from_slice(&hint_object);
        let main_xref = bytes.len() as u64;
        bytes.extend_from_slice(
            b"xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 >>\nstartxref\n0\n%%EOF\n",
        );
        let total = bytes.len() as u64;

        let linearization_dictionary = build_lin(
            total,
            hint_offset,
            hint_length,
            5,
            first_page_end,
            page_count,
            main_xref,
        );
        assert_eq!(linearization_dictionary.len(), placeholder_length);
        bytes[header_length..header_length + linearization_dictionary.len()]
            .copy_from_slice(&linearization_dictionary);
        bytes
    }

    struct Fixture {
        bytes: Vec<u8>,
        first_page_end: u64,
        hint_offset: u64,
        hint_length: u64,
        shared_start: u64,
        content: Vec<u8>,
        shared_offset: usize,
        prefix: Vec<u8>,
    }

    fn valid_fixture() -> Fixture {
        let (prefix, page_object_offset, first_page_end, hint_offset) = build_prefix(1);
        let (content, shared_offset) = make_hint_content(page_object_offset, hint_offset);
        let bytes = assemble(prefix.clone(), first_page_end, &content, shared_offset, 1);
        let header = format!(
            "2 0 obj\n<< /Length {} /S {} >>\nstream\n",
            content.len(),
            shared_offset
        );
        let hint_length = (header.len() + content.len() + b"\nendstream\nendobj\n".len()) as u64;
        Fixture {
            bytes,
            first_page_end,
            hint_offset,
            hint_length,
            shared_start: hint_offset + hint_length,
            content,
            shared_offset,
            prefix,
        }
    }

    #[test]
    fn hints_lead_the_plan_first_page_first_and_are_capped() {
        let fixture = valid_fixture();
        let total = fixture.bytes.len() as u64;
        let plan = plan_ranges(&fixture.bytes, total, &[], 8);

        assert!(plan.hinted);
        assert!(!plan.priority.is_empty());
        assert_eq!(plan.priority[0].0, 0, "first page range starts at 0");
        for pair in plan.priority.windows(2) {
            assert!(
                pair[0].1 <= pair[1].0,
                "ranges overlap or are unsorted: {pair:?}"
            );
        }
        let covers = |start: u64, end: u64| {
            plan.priority
                .iter()
                .any(|&(s, e)| s <= start && e >= end)
        };
        assert!(covers(0, fixture.first_page_end));
        assert!(covers(
            fixture.hint_offset,
            fixture.hint_offset + fixture.hint_length
        ));
        assert!(covers(
            fixture.shared_start,
            fixture.shared_start + SHARED_GROUP_LENGTH
        ));

        let capped = plan_ranges(&fixture.bytes, total, &[], 1);
        assert!(capped.hinted);
        assert_eq!(capped.priority.len(), 1);
        assert_eq!(capped.priority[0].0, 0);

        let none = plan_ranges(&fixture.bytes, total, &[], 0);
        assert!(none.hinted);
        assert!(none.priority.is_empty());
    }

    #[test]
    fn received_ranges_are_subtracted_from_the_hints() {
        let fixture = valid_fixture();
        let total = fixture.bytes.len() as u64;

        // The whole first-page section is already delivered.
        let plan = plan_ranges(&fixture.bytes, total, &[(0, fixture.first_page_end)], 8);
        assert!(plan.hinted);
        assert!(
            !plan
                .priority
                .iter()
                .any(|&(s, e)| s <= 0 && e >= fixture.first_page_end),
            "delivered first page range reappeared: {:?}",
            plan.priority
        );
        assert!(
            plan.priority
                .iter()
                .all(|&(s, _)| s >= fixture.first_page_end),
            "a delivered range reappeared: {:?}",
            plan.priority
        );

        // A prefix trims the first hint range instead of dropping it whole.
        let plan = plan_ranges(&fixture.bytes, total, &[(0, 10)], 8);
        assert!(plan.hinted);
        assert_eq!(plan.priority[0].0, 10);
        assert_eq!(plan.priority[0].1, fixture.first_page_end);
    }

    #[test]
    fn a_non_linearized_buffer_uses_the_plain_missing_ranges() {
        let bytes = b"%PDF-1.7\nnot linearized\n".to_vec();
        let total = bytes.len() as u64;
        let received = [(0u64, 5u64), (10, 15)];

        let plan = plan_ranges(&bytes, total, &received, 8);
        assert!(!plan.hinted);

        let expected = [(5u64, 10u64), (15, total)];
        assert_eq!(plan.priority, expected);

        let capped = plan_ranges(&bytes, total, &received, 1);
        assert!(!capped.hinted);
        assert_eq!(capped.priority, vec![(5, 10)]);
    }

    #[test]
    fn truncated_hint_streams_fall_back_and_never_panic() {
        let fixture = valid_fixture();
        for length in 0..fixture.content.len() {
            let bytes = assemble(
                fixture.prefix.clone(),
                fixture.first_page_end,
                &fixture.content[..length],
                fixture.shared_offset,
                1,
            );
            let total = bytes.len() as u64;
            let plan = plan_ranges(&bytes, total, &[], 8);
            assert!(
                !plan.hinted,
                "truncation to {length} bytes kept hints: {:?}",
                plan.priority
            );
            assert!(!plan.priority.is_empty());
        }
    }

    #[test]
    fn arbitrary_truncations_of_the_file_never_panic() {
        let fixture = valid_fixture();
        for length in 0..fixture.bytes.len() {
            let plan = plan_ranges(&fixture.bytes[..length], length as u64, &[], 8);
            assert!(!plan.hinted, "truncation to {length} bytes kept hints");
        }
        let empty = plan_ranges(&[], 0, &[], 8);
        assert!(!empty.hinted);
        assert!(empty.priority.is_empty());
    }

    #[test]
    fn ranges_past_the_declared_length_are_clamped() {
        let bytes = b"0123456789";
        let plan = plan_ranges(bytes, 4, &[(0, 2), (99, 200)], 8);
        assert!(!plan.hinted);
        assert_eq!(plan.priority, vec![(2, 4)]);

        let plan = plan_ranges(bytes, 0, &[(0, 2)], 8);
        assert!(plan.priority.is_empty());
    }
}
