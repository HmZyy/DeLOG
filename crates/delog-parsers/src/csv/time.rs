use std::borrow::Cow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsvTimeUnit {
    Seconds,
    Milliseconds,
    Microseconds,
    Nanoseconds,
}

impl CsvTimeUnit {
    fn micros_from_int(self, value: i64) -> Option<i64> {
        match self {
            Self::Seconds => value.checked_mul(1_000_000),
            Self::Milliseconds => value.checked_mul(1_000),
            Self::Microseconds => Some(value),
            Self::Nanoseconds => Some(value.div_euclid(1_000)),
        }
    }

    pub fn micros_per_unit(self) -> f64 {
        match self {
            Self::Seconds => 1e6,
            Self::Milliseconds => 1e3,
            Self::Microseconds => 1.0,
            Self::Nanoseconds => 1e-3,
        }
    }
}

const I64_BOUND: f64 = 9_223_372_036_854_775_808.0;

pub fn parse_timestamp_us(cell: &[u8], unit: CsvTimeUnit) -> Option<i64> {
    let text = std::str::from_utf8(cell.trim_ascii()).ok()?;
    if text.is_empty() {
        return None;
    }
    if is_integer(text) {
        return unit.micros_from_int(text.parse::<i64>().ok()?);
    }
    let micros = (text.parse::<f64>().ok()? * unit.micros_per_unit()).round();
    (micros.is_finite() && (-I64_BOUND..I64_BOUND).contains(&micros)).then_some(micros as i64)
}

fn is_integer(text: &str) -> bool {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

pub fn decimal_point(cell: &[u8], delimiter: u8) -> Cow<'_, [u8]> {
    if delimiter != b';' || cell.contains(&b'.') {
        return Cow::Borrowed(cell);
    }
    let mut commas = (0..cell.len()).filter(|index| cell[*index] == b',');
    let (Some(comma), None) = (commas.next(), commas.next()) else {
        return Cow::Borrowed(cell);
    };
    let mut fixed = cell.to_vec();
    fixed[comma] = b'.';
    Cow::Owned(fixed)
}
