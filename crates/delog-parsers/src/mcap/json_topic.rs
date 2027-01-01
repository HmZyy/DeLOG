use std::sync::Arc;

use arrow::array::{ArrayRef, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow::datatypes::DataType;
use delog_core::identity::SourceId;
use delog_core::ingest::ParsedBatch;
use delog_core::schema::TopicSchema;
use delog_core::time::TimestampUs;

use super::json::{self, FieldDtype, Scalar, WantedNode};

pub struct EventTopic {
    pub schema: Arc<TopicSchema>,
    pub ts: Int64Builder,
    pub events: Int64Builder,
    pub rows: usize,
}

impl EventTopic {
    pub fn append(&mut self, ts_us: TimestampUs) {
        self.ts.append_value(ts_us);
        self.events.append_value(1);
        self.rows += 1;
    }

    pub fn take_batch(&mut self, source: SourceId) -> ParsedBatch {
        let timestamps = self.ts.finish();
        let columns: Vec<ArrayRef> = vec![Arc::new(self.events.finish())];
        self.rows = 0;
        ParsedBatch::new(source, Arc::clone(&self.schema), timestamps, columns)
    }
}

/// One channel's column builders and the field set extracted from each payload.
pub struct NumericTopic {
    pub schema: Arc<TopicSchema>,
    pub wanted: WantedNode,
    pub scratch: Vec<Scalar>,
    pub cols: Vec<Col>,
    pub ts: Int64Builder,
    pub rows: usize,
}

pub enum AppendOutcome {
    Ok { drift: bool },
    BadJson,
}

impl NumericTopic {
    pub fn take_batch(&mut self, source: SourceId) -> ParsedBatch {
        let timestamps = self.ts.finish();
        let columns: Vec<ArrayRef> = self.cols.iter_mut().map(Col::finish).collect();
        self.rows = 0;
        ParsedBatch::new(source, Arc::clone(&self.schema), timestamps, columns)
    }

    /// Decode one payload and append one row into the column builders.
    pub fn append(&mut self, ts_us: TimestampUs, data: &[u8]) -> AppendOutcome {
        if json::read_fields(data, &self.wanted, &mut self.scratch).is_err() {
            return AppendOutcome::BadJson;
        }
        self.ts.append_value(ts_us);
        let mut drift = false;
        for (col, scalar) in self.cols.iter_mut().zip(&self.scratch) {
            if matches!(col.append(scalar), Appended::Drift) {
                drift = true;
            }
        }
        self.rows += 1;
        AppendOutcome::Ok { drift }
    }
}

/// A typed Arrow column builder mirroring the schema field order.
pub enum Col {
    Int(Int64Builder),
    Float(Float64Builder),
    Bool(BooleanBuilder),
    Str(StringBuilder),
}

pub enum Appended {
    Value,
    Null,
    /// The payload's JSON type did not match the channel's declared type.
    Drift,
}

impl Col {
    pub fn for_dtype(dtype: FieldDtype) -> Self {
        match dtype {
            FieldDtype::Int => Self::Int(Int64Builder::new()),
            FieldDtype::Float => Self::Float(Float64Builder::new()),
            FieldDtype::Bool => Self::Bool(BooleanBuilder::new()),
            FieldDtype::Str => Self::Str(StringBuilder::new()),
        }
    }

    /// Append one value, coercing int/float where lossless. A type mismatch
    /// appends a null and reports drift rather than dropping the whole row.
    pub fn append(&mut self, scalar: &Scalar) -> Appended {
        match self {
            Self::Int(builder) => match scalar {
                Scalar::Int(value) => {
                    builder.append_value(*value);
                    Appended::Value
                }
                Scalar::Float(value)
                    if value.is_finite()
                        && value.fract() == 0.0
                        && *value >= i64::MIN as f64
                        && *value <= i64::MAX as f64 =>
                {
                    builder.append_value(*value as i64);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
            Self::Float(builder) => match scalar {
                Scalar::Int(value) => {
                    builder.append_value(*value as f64);
                    Appended::Value
                }
                Scalar::Float(value) => {
                    builder.append_value(*value);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
            Self::Bool(builder) => match scalar {
                Scalar::Bool(value) => {
                    builder.append_value(*value);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
            Self::Str(builder) => match scalar {
                Scalar::Str(value) => {
                    builder.append_value(value);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
        }
    }

    pub fn finish(&mut self) -> ArrayRef {
        match self {
            Self::Int(builder) => Arc::new(builder.finish()),
            Self::Float(builder) => Arc::new(builder.finish()),
            Self::Bool(builder) => Arc::new(builder.finish()),
            Self::Str(builder) => Arc::new(builder.finish()),
        }
    }
}

pub fn dtype_of(dtype: FieldDtype) -> DataType {
    match dtype {
        FieldDtype::Int => DataType::Int64,
        FieldDtype::Float => DataType::Float64,
        FieldDtype::Bool => DataType::Boolean,
        FieldDtype::Str => DataType::Utf8,
    }
}
