//! Pure multi-touch pinch tracking, independent of GTK.
//!
//! GTK 4.8's X11 backend reports touchscreens under the virtual core pointer
//! (`GDK_SOURCE_MOUSE`), which breaks `GtkGestureZoom` on ETAP 23. The canvas
//! feeds raw `GDK_TOUCH_*` events into this tracker as a fallback while the
//! native gesture remains active for touchpads and fixed GTK builds.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchAction {
    Begin,
    Scale { scale: f64, focal: (f64, f64) },
    End,
}

pub struct TouchPinchTracker<K> {
    points: Vec<(K, (f64, f64))>,
    start_distance: Option<f64>,
}

impl<K> TouchPinchTracker<K> {
    pub fn new() -> Self {
        Self {
            points: Vec::new(),
            start_distance: None,
        }
    }
}

impl<K> Default for TouchPinchTracker<K> {
    fn default() -> Self {
        Self::new()
    }
}

const MIN_DISTANCE: f64 = 1e-3;

impl<K: Eq + Clone> TouchPinchTracker<K> {
    fn metrics(&self) -> Option<((f64, f64), f64)> {
        if self.points.len() != 2 {
            return None;
        }
        let (x1, y1) = self.points[0].1;
        let (x2, y2) = self.points[1].1;
        let distance = (x2 - x1).hypot(y2 - y1);
        if !distance.is_finite() || distance < MIN_DISTANCE {
            return None;
        }
        Some((((x1 + x2) * 0.5, (y1 + y2) * 0.5), distance))
    }

    pub fn touch_begin(&mut self, id: K, x: f64, y: f64) -> Option<TouchAction> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        if self.points.iter().any(|(existing, _)| *existing == id) {
            return self.touch_update(id, x, y);
        }
        self.points.push((id, (x, y)));

        match self.points.len() {
            1 => None,
            2 => {
                if let Some((_, distance)) = self.metrics() {
                    if self.start_distance.is_none() {
                        self.start_distance = Some(distance);
                        return Some(TouchAction::Begin);
                    }
                }
                None
            }
            _ => {
                if self.start_distance.take().is_some() {
                    Some(TouchAction::End)
                } else {
                    None
                }
            }
        }
    }

    pub fn touch_update(&mut self, id: K, x: f64, y: f64) -> Option<TouchAction> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let point = self
            .points
            .iter_mut()
            .find(|(existing, _)| *existing == id)?;
        point.1 = (x, y);

        if self.points.len() != 2 {
            return None;
        }
        let (focal, distance) = self.metrics()?;
        if let Some(start) = self.start_distance {
            let scale = distance / start;
            if scale.is_finite() {
                return Some(TouchAction::Scale { scale, focal });
            }
        } else {
            self.start_distance = Some(distance);
            return Some(TouchAction::Begin);
        }
        None
    }

    pub fn touch_end(&mut self, id: K) -> Option<TouchAction> {
        let index = self
            .points
            .iter()
            .position(|(existing, _)| *existing == id)?;
        self.points.remove(index);

        if self.points.len() < 2 {
            if self.start_distance.take().is_some() {
                return Some(TouchAction::End);
            }
            return None;
        }
        if self.points.len() == 2 && self.start_distance.is_none() {
            if let Some((_, distance)) = self.metrics() {
                self.start_distance = Some(distance);
                return Some(TouchAction::Begin);
            }
        }
        None
    }

    pub fn cancel_all(&mut self) -> Option<TouchAction> {
        self.points.clear();
        self.start_distance.take().map(|_| TouchAction::End)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn two_fingers_begin_scale_around_midpoint_and_end() {
        let mut tracker = TouchPinchTracker::new();
        assert_eq!(tracker.touch_begin(1u64, 100.0, 200.0), None);
        assert_eq!(
            tracker.touch_begin(2u64, 200.0, 200.0),
            Some(TouchAction::Begin)
        );

        let Some(TouchAction::Scale { scale, focal }) = tracker.touch_update(1u64, 50.0, 200.0)
        else {
            panic!("expected scale after spreading fingers");
        };
        assert!(scale > 1.0, "scale should grow, got {scale}");
        assert!(approx(scale, 1.5), "expected 300/200, got {scale}");
        assert!(
            approx(focal.0, 125.0) && approx(focal.1, 200.0),
            "focal {focal:?}"
        );

        let Some(TouchAction::Scale { scale, .. }) = tracker.touch_update(2u64, 100.0, 200.0)
        else {
            panic!("expected scale after closing fingers");
        };
        assert!(scale < 1.0, "scale should shrink, got {scale}");
        assert!(
            approx(scale, 0.5),
            "expected closing to half distance, got {scale}"
        );

        assert_eq!(tracker.touch_end(2u64), Some(TouchAction::End));
        assert_eq!(tracker.touch_end(1u64), None);
        assert_eq!(tracker.touch_begin(3u64, 0.0, 0.0), None);
        assert_eq!(
            tracker.touch_begin(4u64, 50.0, 0.0),
            Some(TouchAction::Begin)
        );
    }

    #[test]
    fn third_finger_ends_session_and_unknown_ids_are_ignored() {
        let mut tracker = TouchPinchTracker::new();
        assert_eq!(tracker.touch_update(99u64, 1.0, 1.0), None);
        assert_eq!(tracker.touch_begin(1u64, 0.0, 0.0), None);
        assert_eq!(
            tracker.touch_begin(2u64, 100.0, 0.0),
            Some(TouchAction::Begin)
        );
        assert_eq!(
            tracker.touch_begin(3u64, 50.0, 100.0),
            Some(TouchAction::End)
        );
        // Extra fingers do not produce scale events.
        assert_eq!(tracker.touch_update(1u64, 10.0, 0.0), None);
        assert_eq!(tracker.touch_end(99u64), None);
    }

    #[test]
    fn zero_distance_is_not_a_pinch_until_fingers_separate() {
        let mut tracker = TouchPinchTracker::new();
        assert_eq!(tracker.touch_begin(1u64, 10.0, 10.0), None);
        assert_eq!(tracker.touch_begin(2u64, 10.0, 10.0), None);
        assert_eq!(
            tracker.touch_update(2u64, 60.0, 10.0),
            Some(TouchAction::Begin)
        );
        let Some(TouchAction::Scale { scale, .. }) = tracker.touch_update(2u64, 110.0, 10.0) else {
            panic!("expected scale after separation");
        };
        assert!(approx(scale, 2.0), "expected 100/50, got {scale}");
        assert_eq!(tracker.cancel_all(), Some(TouchAction::End));
        assert_eq!(tracker.cancel_all(), None);
    }

    #[test]
    fn cancel_all_ends_only_active_session_and_allows_restart() {
        let mut tracker = TouchPinchTracker::new();
        assert_eq!(tracker.cancel_all(), None);
        assert_eq!(tracker.touch_begin(1u64, 0.0, 0.0), None);
        assert_eq!(
            tracker.touch_begin(2u64, 40.0, 0.0),
            Some(TouchAction::Begin)
        );
        assert_eq!(tracker.cancel_all(), Some(TouchAction::End));
        assert_eq!(tracker.touch_update(1u64, 10.0, 0.0), None);
        assert_eq!(tracker.touch_begin(3u64, 60.0, 10.0), None);
        assert_eq!(
            tracker.touch_begin(4u64, 60.0, 110.0),
            Some(TouchAction::Begin)
        );
    }
}
