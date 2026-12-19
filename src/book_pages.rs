//! Printed ("book") page number detection and PDF <-> book page mapping.
//!
//! Many textbook PDFs have a constant offset between the printed page number
//! and the PDF page index (cover/TOC pages, inserts, etc.). This module is
//! pure logic: the PDFium worker extracts edge text glyphs, and the viewer
//! uses [`BookMap`] to accept book page numbers in the page box and show both
//! book and PDF numbers in the UI.

/// Fraction of the page height at the top and bottom where a printed page
/// number is searched for.
pub const EDGE_BAND_FRACTION: f64 = 0.15;
const MAX_PAGE_NUMBER_DIGITS: usize = 4;
const MIN_SUPPORT: usize = 3;
const SUPPORT_NUMERATOR: usize = 3;
const SUPPORT_DENOMINATOR: usize = 5;
const MAX_OFFSET: i64 = 100_000;

/// One text glyph box in PDF user space (origin bottom-left, units = points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextChar {
    pub ch: char,
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
    pub top: f64,
}

impl TextChar {
    pub fn new(ch: char, left: f64, right: f64, bottom: f64, top: f64) -> Self {
        Self {
            ch,
            left,
            right,
            bottom,
            top,
        }
    }

    fn height(&self) -> f64 {
        self.top - self.bottom
    }

    fn center_y(&self) -> f64 {
        (self.top + self.bottom) * 0.5
    }
}

/// Constant offset between a PDF's 1-based page index and the printed page
/// number: `book = pdf_1based + offset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BookMap {
    pub offset: i32,
}

impl BookMap {
    pub fn new(offset: i32) -> Self {
        Self { offset }
    }

    /// Printed number shown for a 0-based PDF page index. May be <= 0 for
    /// unnumbered cover pages before the printed numbering starts.
    pub fn book_page_for_pdf(&self, pdf_index0: usize) -> i64 {
        pdf_index0 as i64 + 1 + self.offset as i64
    }

    /// 0-based PDF page index for a printed page number, clamped to the
    /// document bounds. Out-of-range input keeps the existing behavior of
    /// jumping to the first/last page instead of failing silently.
    pub fn pdf_index_for_book(&self, book_page: i64, page_count: usize) -> Option<usize> {
        if page_count == 0 {
            return None;
        }
        let raw = book_page
            .saturating_sub(self.offset as i64)
            .saturating_sub(1);
        Some(raw.clamp(0, page_count as i64 - 1) as usize)
    }

    /// Number printed on the last page according to this map.
    pub fn book_total(&self, page_count: usize) -> i64 {
        page_count as i64 + self.offset as i64
    }
}

fn is_dash(ch: char) -> bool {
    matches!(ch, '-' | '\u{2013}' | '\u{2014}' | '\u{2212}')
}

fn line_stats(line: &[TextChar]) -> (f64, f64) {
    let mut sum_y = 0.0;
    let mut sum_h = 0.0;
    let mut height_count = 0usize;
    for c in line {
        sum_y += c.center_y();
        let h = c.height().abs();
        if !c.ch.is_whitespace() && h > 0.1 {
            sum_h += h;
            height_count += 1;
        }
    }
    let mean_y = sum_y / line.len().max(1) as f64;
    let mean_h = if height_count > 0 {
        sum_h / height_count as f64
    } else {
        1.0
    };
    (mean_y, mean_h.max(0.5))
}

fn cluster_lines(chars: &[TextChar]) -> Vec<Vec<TextChar>> {
    let mut sorted: Vec<TextChar> = chars
        .iter()
        .copied()
        .filter(|c| {
            c.left.is_finite() && c.right.is_finite() && c.bottom.is_finite() && c.top.is_finite()
        })
        .collect();
    sorted.sort_by(|a, b| {
        a.center_y()
            .total_cmp(&b.center_y())
            .then_with(|| a.left.total_cmp(&b.left))
            .then_with(|| a.right.total_cmp(&b.right))
    });

    let mut lines: Vec<Vec<TextChar>> = Vec::new();
    for c in sorted {
        let placed = if let Some(line) = lines.last_mut() {
            let (mean_y, mean_h) = line_stats(line);
            let char_h = c.height().abs();
            let tolerance = (0.35 * mean_h.max(char_h).max(1.0)).max(1.0);
            if (c.center_y() - mean_y).abs() <= tolerance {
                line.push(c);
                true
            } else {
                false
            }
        } else {
            false
        };
        if !placed {
            lines.push(vec![c]);
        }
    }
    for line in &mut lines {
        line.sort_by(|a, b| {
            a.left
                .total_cmp(&b.left)
                .then_with(|| a.center_y().total_cmp(&b.center_y()))
        });
    }
    lines
}

#[derive(Clone, Debug)]
struct Token {
    text: String,
    left: f64,
    right: f64,
    center_y_sum: f64,
    center_y_count: f64,
}

fn line_tokens(line: &[TextChar], line_height: f64) -> Vec<Token> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut cur: Option<Token> = None;
    let mut prev_right: Option<f64> = None;

    let flush = |cur: &mut Option<Token>, tokens: &mut Vec<Token>| {
        if let Some(token) = cur.take() {
            if !token.text.is_empty() {
                tokens.push(token);
            }
        }
    };

    for c in line {
        if c.ch.is_whitespace() {
            flush(&mut cur, &mut tokens);
            prev_right = Some(prev_right.map_or(c.right, |p| p.max(c.right)));
            continue;
        }
        if let Some(pr) = prev_right {
            if cur.is_some() && c.left - pr > 0.6 * line_height {
                flush(&mut cur, &mut tokens);
            }
        }
        match cur.as_mut() {
            Some(token) => {
                token.text.push(c.ch);
                token.right = token.right.max(c.right);
                token.center_y_sum += c.center_y();
                token.center_y_count += 1.0;
            }
            None => {
                cur = Some(Token {
                    text: c.ch.to_string(),
                    left: c.left,
                    right: c.right,
                    center_y_sum: c.center_y(),
                    center_y_count: 1.0,
                });
            }
        }
        prev_right = Some(c.right);
    }
    flush(&mut cur, &mut tokens);
    tokens
}

fn parse_number_segment(tokens: &[Token]) -> Option<(u32, f64, f64)> {
    let mut number: Option<u32> = None;
    for token in tokens {
        if token.text.chars().all(is_dash) {
            continue;
        }
        let trimmed = token.text.trim_matches(is_dash);
        if trimmed.is_empty() {
            continue;
        }
        if !trimmed.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        if trimmed.len() > MAX_PAGE_NUMBER_DIGITS {
            return None;
        }
        let value: u32 = trimmed.parse().ok()?;
        if value == 0 || number.is_some() {
            return None;
        }
        number = Some(value);
    }
    let value = number?;
    let mut left = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    let mut cy_sum = 0.0;
    let mut cy_count = 0.0;
    for token in tokens {
        left = left.min(token.left);
        right = right.max(token.right);
        cy_sum += token.center_y_sum;
        cy_count += token.center_y_count;
    }
    if cy_count <= 0.0 || !left.is_finite() || !right.is_finite() {
        return None;
    }
    Some((value, (left + right) * 0.5, cy_sum / cy_count))
}

/// Finds the most likely printed page number among the characters in the top
/// or bottom edge band of a page.
pub fn detect_printed_page_number(
    chars: &[TextChar],
    page_width: f64,
    page_height: f64,
) -> Option<u32> {
    if !page_width.is_finite()
        || !page_height.is_finite()
        || page_width <= 0.0
        || page_height <= 0.0
    {
        return None;
    }
    let footer_limit = page_height * EDGE_BAND_FRACTION;
    let header_limit = page_height * (1.0 - EDGE_BAND_FRACTION);
    let band_chars: Vec<TextChar> = chars
        .iter()
        .copied()
        .filter(|c| {
            let y = c.center_y();
            c.left.is_finite()
                && c.right.is_finite()
                && c.bottom.is_finite()
                && c.top.is_finite()
                && y >= 0.0
                && y <= page_height
                && (y <= footer_limit || y >= header_limit)
        })
        .collect();

    let mut footer: Vec<(f64, f64, u32)> = Vec::new();
    let mut header: Vec<(f64, f64, u32)> = Vec::new();

    for line in cluster_lines(&band_chars) {
        let (_, line_height) = line_stats(&line);
        let tokens = line_tokens(&line, line_height);
        if tokens.is_empty() {
            continue;
        }
        let mut segment: Vec<Token> = Vec::new();
        let mut last_right = f64::NEG_INFINITY;
        let mut segments: Vec<Vec<Token>> = Vec::new();
        for token in tokens {
            if !segment.is_empty() && token.left - last_right > 1.2 * line_height {
                segments.push(std::mem::take(&mut segment));
            }
            last_right = token.right;
            segment.push(token);
        }
        if !segment.is_empty() {
            segments.push(segment);
        }

        for segment in segments {
            let Some((value, center_x, center_y)) = parse_number_segment(&segment) else {
                continue;
            };
            let score = (center_x - page_width * 0.5).abs();
            if center_y <= footer_limit {
                footer.push((score, center_y, value));
            } else if center_y >= header_limit {
                header.push((score, center_y, value));
            }
        }
    }

    let pick = |mut candidates: Vec<(f64, f64, u32)>, prefer_low: bool| -> Option<u32> {
        candidates.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| {
                    if prefer_low {
                        a.1.total_cmp(&b.1)
                    } else {
                        b.1.total_cmp(&a.1)
                    }
                })
                .then_with(|| a.2.cmp(&b.2))
        });
        candidates.first().map(|c| c.2)
    };

    pick(footer, true).or_else(|| pick(header, false))
}

/// Infers a document-wide [`BookMap`] from detected printed page numbers.
/// Returns `None` when the numbering is absent, matches the PDF numbering
/// (offset 0), or lacks a clear majority.
pub fn infer_book_map(labels: &[Option<u32>]) -> Option<BookMap> {
    use std::collections::HashMap;

    let mut counts: HashMap<i64, usize> = HashMap::new();
    let mut labeled = 0usize;
    for (index, label) in labels.iter().enumerate() {
        let Some(number) = *label else {
            continue;
        };
        if number == 0 {
            continue;
        }
        let offset = number as i64 - (index as i64 + 1);
        if offset.abs() > MAX_OFFSET {
            continue;
        }
        labeled += 1;
        *counts.entry(offset).or_insert(0) += 1;
    }
    if labeled == 0 {
        return None;
    }

    let (offset, support) = counts.into_iter().max_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| b.0.abs().cmp(&a.0.abs()))
            .then_with(|| b.0.cmp(&a.0))
    })?;
    if offset == 0
        || support < MIN_SUPPORT
        || support * SUPPORT_DENOMINATOR < labeled * SUPPORT_NUMERATOR
    {
        return None;
    }
    i32::try_from(offset).ok().map(BookMap::new)
}

/// Picks up to `limit` evenly spaced 0-based page indices (including the first
/// and last page) for cheap document-wide printed page number sampling.
pub fn sample_indices(page_count: usize, limit: usize) -> Vec<usize> {
    if page_count == 0 || limit == 0 {
        return Vec::new();
    }
    if page_count <= limit {
        return (0..page_count).collect();
    }
    if limit == 1 {
        return vec![0];
    }
    let mut out = Vec::with_capacity(limit);
    for i in 0..limit {
        let index = i * (page_count - 1) / (limit - 1);
        if out.last() != Some(&index) {
            out.push(index);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_at(text: &str, x: f64, y: f64, width: f64, height: f64) -> Vec<TextChar> {
        text.chars()
            .enumerate()
            .map(|(i, ch)| {
                let left = x + i as f64 * width;
                TextChar::new(ch, left, left + width, y, y + height)
            })
            .collect()
    }

    #[test]
    fn detects_isolated_footer_number_and_ignores_header_text() {
        let mut chars = text_at("1. Tema / ENERJI", 40.0, 760.0, 8.0, 10.0);
        chars.extend(text_at("38", 294.0, 28.0, 6.0, 10.0));
        assert_eq!(detect_printed_page_number(&chars, 595.0, 800.0), Some(38));
    }

    #[test]
    fn detects_top_edge_number_and_prefers_footer_when_both_exist() {
        let footer = text_at("42", 280.0, 25.0, 6.0, 10.0);
        let mut chars = text_at("7", 40.0, 760.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), Some(7));
        chars.extend(footer);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), Some(42));
    }

    #[test]
    fn rejects_numbers_embedded_in_text_or_decimals() {
        let chars = text_at("Page 38", 260.0, 28.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), None);

        let chars = text_at("38.", 292.0, 28.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), None);

        let chars = text_at("1.1", 292.0, 28.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), None);

        let chars = text_at("2024", 292.0, 400.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), None);
    }

    #[test]
    fn accepts_dashed_page_numbers_and_ignores_long_or_zero_numbers() {
        let mut chars = text_at("- 38 -", 270.0, 28.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), Some(38));
        chars = text_at("0", 292.0, 28.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), None);
        chars = text_at("12345", 270.0, 28.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), None);
    }

    #[test]
    fn infers_dominant_offset_from_labeled_pages() {
        let labels = vec![
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(7),
            Some(8),
            Some(9),
            Some(10),
        ];
        let map = infer_book_map(&labels).unwrap();
        assert_eq!(map, BookMap::new(-1));
        assert_eq!(map.book_page_for_pdf(7), 7);
        assert_eq!(map.pdf_index_for_book(7, labels.len()), Some(7));
        assert_eq!(map.book_total(labels.len()), 10);
    }

    #[test]
    fn infer_rejects_identity_absent_or_noisy_labels() {
        assert_eq!(infer_book_map(&[]), None);
        assert_eq!(infer_book_map(&[None, None, None, None]), None);
        // Printed numbers equal PDF page numbers: no mapping UI needed.
        assert_eq!(infer_book_map(&[Some(1), Some(2), Some(3), Some(4)]), None);
        // Fewer than 3 agreeing pages is not reliable.
        assert_eq!(
            infer_book_map(&[None, None, None, None, Some(9), Some(10)]),
            None
        );
        // Sparse/noisy labels without a clear majority are rejected.
        let noisy = vec![
            Some(10),
            Some(2),
            Some(11),
            None,
            Some(4),
            None,
            Some(13),
            None,
        ];
        assert_eq!(infer_book_map(&noisy), None);
    }

    #[test]
    fn infer_requires_three_fifths_majority_and_takes_positive_offset() {
        // Three of five labeled pages agree on offset +9.
        let labels = vec![
            Some(10),
            None,
            Some(11),
            None,
            Some(60), // one chapter opener with a stray label
            None,
            Some(13),
            None,
            None,
            Some(99),
        ];
        // index 0 -> 1 + 9 = 10, index 2 -> 3 + 9 = 12? Fix labels below.
        let labels2 = vec![
            Some(10),
            None,
            Some(12),
            None,
            Some(60),
            None,
            Some(16),
            None,
            None,
            Some(99),
        ];
        let _ = labels;
        // 3 of 5 agree on +9, 2 outliers: accepted.
        let map = infer_book_map(&labels2).unwrap();
        assert_eq!(map.offset, 9);
        // Exactly 3/5 agreeing is the boundary; 2/5 is rejected.
        let labels3 = vec![Some(10), None, Some(12), None, Some(60), None, Some(70)];
        assert_eq!(infer_book_map(&labels3), None);
    }

    #[test]
    fn ignores_far_away_noise_and_long_numbers() {
        let mut chars = text_at("2024", 292.0, 780.0, 6.0, 10.0);
        // A header year is a valid isolated 4-digit token in the band.
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), Some(2024));
        // Non-finite or degenerate pages yield no candidate.
        chars = text_at("38", 292.0, 28.0, 6.0, 10.0);
        assert_eq!(detect_printed_page_number(&chars, 0.0, 0.0), None);
        assert_eq!(detect_printed_page_number(&chars, f64::NAN, 800.0), None);
    }

    #[test]
    fn chooses_centered_candidate_in_footer_and_prefers_footer() {
        let mut chars = text_at("7", 40.0, 760.0, 6.0, 10.0);
        chars.extend(text_at("2024", 40.0, 760.0, 6.0, 10.0));
        let mut footer_left = text_at("12", 20.0, 24.0, 6.0, 10.0);
        let footer_center = text_at("37", 294.0, 24.0, 6.0, 10.0);
        chars.extend(footer_left.drain(..));
        chars.extend(footer_center);
        assert_eq!(detect_printed_page_number(&chars, 600.0, 800.0), Some(37));
    }

    #[test]
    fn sample_indices_are_bounded_evenly_spaced_and_include_ends() {
        assert!(sample_indices(0, 8).is_empty());
        assert!(sample_indices(8, 0).is_empty());
        assert_eq!(sample_indices(3, 8), vec![0, 1, 2]);
        assert_eq!(sample_indices(10, 4), vec![0, 3, 6, 9]);
        assert_eq!(sample_indices(10, 1), vec![0]);
        let s = sample_indices(193, 48);
        assert_eq!(s.len(), 48);
        assert_eq!(s.first(), Some(&0));
        assert_eq!(s.last(), Some(&192));
        assert!(s.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn positive_offset_mapping_and_clamping() {
        let map = BookMap::new(9);
        assert_eq!(map.book_page_for_pdf(0), 10);
        assert_eq!(map.pdf_index_for_book(10, 10), Some(0));
        assert_eq!(map.pdf_index_for_book(19, 10), Some(9));
        assert_eq!(map.pdf_index_for_book(5, 10), Some(0));
        assert_eq!(map.pdf_index_for_book(99, 10), Some(9));
        assert_eq!(map.book_total(10), 19);
        assert_eq!(map.pdf_index_for_book(10, 0), None);
        // Unnumbered cover pages before printed page 1 may be <= 0.
        let negative = BookMap::new(-2);
        assert_eq!(negative.book_page_for_pdf(0), -1);
        assert_eq!(negative.book_page_for_pdf(2), 1);
    }
}
