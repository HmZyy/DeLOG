use super::decode::Value;

const TOLERANCE_NS: i128 = 1_000_000_000;

#[derive(Debug, Clone)]
pub struct Candidate {
    pub slot: usize,
    pub name: String,
    pub scale: i64,
}

impl Candidate {
    pub fn new(slot: usize, name: &str, scale: i64) -> Self {
        Self {
            slot,
            name: name.to_owned(),
            scale,
        }
    }

    pub fn to_us(&self, value: i64) -> i64 {
        (i128::from(value) * i128::from(self.scale)).div_euclid(1000) as i64
    }

    pub fn nanos(&self, value: Value) -> Option<i128> {
        let value = match value {
            Value::Int(value) => i128::from(value),
            Value::UInt(value) => i128::from(value),
            _ => return None,
        };
        Some(value * i128::from(self.scale))
    }
}

#[derive(Debug)]
struct Track {
    candidate: Candidate,
    rejected: Option<String>,
    last: Option<i128>,
    first_lead: Option<i128>,
    starts_at_publish: bool,
}

#[derive(Debug)]
pub struct ElementClock {
    tracks: Vec<Track>,
    previous_log: Option<u64>,
}

pub enum Choice {
    Element(Candidate),
    Message { reason: String, rejected: bool },
}

impl ElementClock {
    pub fn new(candidates: &[Candidate]) -> Self {
        let tracks = candidates
            .iter()
            .map(|candidate| Track {
                candidate: candidate.clone(),
                rejected: None,
                last: None,
                first_lead: None,
                starts_at_publish: true,
            })
            .collect();
        Self {
            tracks,
            previous_log: None,
        }
    }

    pub fn has_candidates(&self) -> bool {
        !self.tracks.is_empty()
    }

    pub fn observe(
        &mut self,
        log_ns: u64,
        publish_ns: u64,
        rows: usize,
        value: impl Fn(usize, usize) -> Value,
    ) {
        let interval = self
            .previous_log
            .replace(log_ns)
            .map(|previous| i128::from(log_ns.abs_diff(previous)));
        for track in &mut self.tracks {
            if track.rejected.is_none()
                && let Err(reason) = track.observe(log_ns, publish_ns, interval, rows, &value)
            {
                track.rejected = Some(reason);
            }
        }
    }

    pub fn choose(mut self) -> Choice {
        for track in &mut self.tracks {
            if let Some(lead) = track.first_lead
                && track.rejected.is_none()
            {
                track.rejected = Some(distance(lead));
            }
        }
        if self.tracks.is_empty() {
            return Choice::Message {
                reason: "its elements have no timestamp field".into(),
                rejected: false,
            };
        }
        let fit: Vec<&Track> = self
            .tracks
            .iter()
            .filter(|t| t.rejected.is_none())
            .collect();
        let exact: Vec<&Track> = fit
            .iter()
            .copied()
            .filter(|t| t.starts_at_publish)
            .collect();
        match (fit.as_slice(), exact.as_slice()) {
            ([only], _) | (_, [only]) => Choice::Element(only.candidate.clone()),
            ([], _) => Choice::Message {
                reason: self
                    .tracks
                    .iter()
                    .filter_map(|t| {
                        let reason = t.rejected.as_ref()?;
                        Some(format!("`{}` {reason}", t.candidate.name))
                    })
                    .collect::<Vec<_>>()
                    .join("; "),
                rejected: true,
            },
            _ => Choice::Message {
                reason: format!(
                    "several fields fit equally well: {}",
                    fit.iter()
                        .map(|t| format!("`{}`", t.candidate.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                rejected: true,
            },
        }
    }
}

impl Track {
    fn observe(
        &mut self,
        log_ns: u64,
        publish_ns: u64,
        interval: Option<i128>,
        rows: usize,
        value: &impl Fn(usize, usize) -> Value,
    ) -> Result<(), String> {
        if let (Some(lead), Some(interval)) = (self.first_lead, interval) {
            if lead > TOLERANCE_NS + interval {
                return Err(distance(lead));
            }
            self.first_lead = None;
        }
        let message_time = i128::from(log_ns);
        for row in 0..rows {
            let Some(time) = self.candidate.nanos(value(row, self.candidate.slot)) else {
                return Err("is missing from some elements".into());
            };
            if row == 0 && time != i128::from(publish_ns) {
                self.starts_at_publish = false;
            }
            if time > message_time + TOLERANCE_NS {
                return Err(distance(time - message_time));
            }
            if row + 1 == rows && time < message_time - TOLERANCE_NS {
                return Err(distance(message_time - time));
            }
            let lead = message_time - time;
            if lead > TOLERANCE_NS {
                match interval {
                    Some(interval) if lead > TOLERANCE_NS + interval => {
                        return Err(distance(lead));
                    }
                    Some(_) => {}
                    None => {
                        self.first_lead = Some(self.first_lead.map_or(lead, |l| l.max(lead)));
                    }
                }
            }
            match self.last {
                Some(last) if time < last => return Err("goes backwards".into()),
                Some(last) if time == last && row > 0 => {
                    return Err("repeats within a message".into());
                }
                _ => {}
            }
            self.last = Some(time);
        }
        Ok(())
    }
}

fn distance(ns: i128) -> String {
    format!("is {:.3} s away from the message time", ns as f64 / 1e9)
}
