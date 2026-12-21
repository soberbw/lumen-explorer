/// Justified aspect-ratio-preserving photo/video wall row layout (no cropping).
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoRow {
    pub start: usize,
    pub end: usize,
    pub height: f32,
    pub item_widths: Vec<f32>,
}

pub fn justify_photo_rows(aspects: &[f32], container_width: f32, target_height: f32, gap: f32) -> Vec<PhotoRow> {
    let n = aspects.len();
    if n == 0 || target_height <= 0.0 {
        return Vec::new();
    }
    if container_width <= 40.0 {
        return (0..n)
            .map(|i| {
                let ratio = aspects[i].clamp(0.25, 4.0);
                PhotoRow {
                    start: i,
                    end: i + 1,
                    height: target_height,
                    item_widths: vec![(target_height * ratio).min(container_width.max(40.0))],
                }
            })
            .collect();
    }

    let mut rows = Vec::new();
    let mut start = 0usize;

    while start < n {
        let mut sum_ratios = 0.0f32;
        let mut end = start;
        loop {
            let r = aspects[end].clamp(0.22, 5.0);
            sum_ratios += r;
            let count = (end - start + 1) as f32;
            let total_gaps = gap * (count - 1.0);
            let natural_w = sum_ratios * target_height + total_gaps;

            if natural_w >= container_width {
                let with_h = ((container_width - total_gaps).max(24.0)) / sum_ratios;
                if count > 1.0 {
                    let prev_sum = sum_ratios - r;
                    let prev_gaps = gap * (count - 2.0);
                    let without_h = ((container_width - prev_gaps).max(24.0)) / prev_sum;
                    if (without_h / target_height).ln().abs() < (with_h / target_height).ln().abs() {
                        let widths = (start..end)
                            .map(|k| aspects[k].clamp(0.22, 5.0) * without_h)
                            .collect();
                        rows.push(PhotoRow {
                            start,
                            end,
                            height: without_h.clamp(72.0, target_height * 1.9),
                            item_widths: widths,
                        });
                        start = end;
                        break;
                    }
                }
                let widths = (start..=end)
                    .map(|k| aspects[k].clamp(0.22, 5.0) * with_h)
                    .collect();
                rows.push(PhotoRow {
                    start,
                    end: end + 1,
                    height: with_h.clamp(72.0, target_height * 1.9),
                    item_widths: widths,
                });
                start = end + 1;
                break;
            }

            end += 1;
            if end == n {
                let widths = (start..n)
                    .map(|k| aspects[k].clamp(0.22, 5.0) * target_height)
                    .collect();
                rows.push(PhotoRow {
                    start,
                    end: n,
                    height: target_height,
                    item_widths: widths,
                });
                start = n;
                break;
            }
        }
    }

    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn justified_rows_cover_all_items() {
        let aspects = vec![1.77, 0.56, 1.0, 1.33, 0.75, 1.5, 2.35];
        let rows = justify_photo_rows(&aspects, 900.0, 180.0, 8.0);
        let total: usize = rows.iter().map(|r| r.end - r.start).sum();
        assert_eq!(total, aspects.len());
    }
}
