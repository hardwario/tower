//! How strongly something shakes, out of a burst of an accelerometer's samples: the root mean square of the
//! acceleration without its mean, which is gravity (and the sensor's offset), over the three axes together.
//! So it does not matter which way up the sensor sits, nor in which direction it shakes.

/// The strength of `samples` (x, y, z in thousandths of g), in hundredths of m/s². `None` of fewer than two.
pub fn strength(samples: &[[i16; 3]]) -> Option<i32> {
    let n = samples.len() as i64;
    if n < 2 {
        return None;
    }
    // The variance of each axis times n²: whole numbers all the way.
    let spread: i64 = (0..3)
        .map(|axis| {
            let values = samples.iter().map(|sample| i64::from(sample[axis]));
            let (sum, squares) = values.fold((0, 0), |(sum, squares), v| (sum + v, squares + v * v));
            n * squares - sum * sum
        })
        .sum();
    // 1 mg is 0.980665 hundredths of m/s². Four times the square is twice the root, to round it.
    let square = spread as u64 * 9617 / 2500 / (n * n) as u64;
    Some((square.isqrt() as i32 + 1) / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 32 samples of a shake of `mg` at its peak, along `axis`, on top of `still`.
    fn shaken(still: [i16; 3], axis: usize, mg: f64) -> [[i16; 3]; 32] {
        core::array::from_fn(|i| {
            let mut sample = still;
            sample[axis] += (mg * (i as f64 * core::f64::consts::TAU / 8.0).sin()).round() as i16;
            sample
        })
    }

    #[test]
    fn at_rest_is_nothing_whichever_way_up() {
        for still in [[0, 0, 1000], [1000, 0, 0], [-577, 577, -577], [0; 3]] {
            assert_eq!(strength(&[still; 32]), Some(0));
        }
    }

    #[test]
    fn a_shake_is_its_root_mean_square() {
        // 500 mg at the peak is 354 mg, 3.47 m/s².
        for axis in 0..3 {
            assert_eq!(strength(&shaken([0, 0, 1000], axis, 500.0)), Some(347));
            assert_eq!(strength(&shaken([1000, 0, 0], axis, 500.0)), Some(347));
        }
        assert_eq!(strength(&shaken([0, 0, 1000], 0, 20.0)), Some(14));
    }

    #[test]
    fn the_strongest_shake_the_sensor_knows() {
        let samples: [[i16; 3]; 32] = core::array::from_fn(|i| [if i % 2 == 0 { 2044 } else { -2048 }; 3]);
        // All three axes from end to end: 2 g, times the root of 3.
        assert_eq!(strength(&samples), Some(3475));
    }

    #[test]
    fn a_noisy_board_at_rest() {
        // The last digit of a sample is 4 mg, and it flickers.
        let samples: [[i16; 3]; 32] =
            core::array::from_fn(|i| [0, 4 * (i as i16 % 2), 1000 + 4 * (i as i16 / 2 % 2)]);
        assert_eq!(strength(&samples), Some(3));
        assert_eq!(strength(&samples[..1]), None);
        assert_eq!(strength(&[]), None);
    }
}
