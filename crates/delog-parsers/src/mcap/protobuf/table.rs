use std::collections::HashSet;
use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, BooleanBuilder, Float32Builder, Float64Builder, Int32Builder, Int64Array,
    Int64Builder, StringBuilder, UInt32Builder, UInt64Array, UInt64Builder, new_null_array,
};
use arrow::datatypes::DataType;
use delog_core::identity::SourceId;
use delog_core::ingest::ParsedBatch;
use delog_core::schema::{FieldSchema, SchemaError, TopicSchema};

use super::decode::{MAX_LIST_COLUMNS, TableScratch, Value};
use super::element_time::{Candidate, Choice, ElementClock};
use super::plan::{ColumnSpec, ColumnType, MAX_COLUMNS, TablePlan};

#[derive(Clone, Copy)]
pub struct MessageTime {
    pub log_ns: u64,
    pub publish_ns: u64,
}

impl MessageTime {
    fn row_us(self) -> i64 {
        (self.log_ns / 1000) as i64
    }
}

enum Col {
    I32(Int32Builder),
    I64(Int64Builder),
    U32(UInt32Builder),
    U64(UInt64Builder),
    F32(Float32Builder),
    F64(Float64Builder),
    Bool(BooleanBuilder),
    Str(StringBuilder),
    EnumName(Arc<std::collections::HashMap<i32, String>>, StringBuilder),
}

impl Col {
    fn new(ty: &ColumnType) -> Self {
        match ty {
            ColumnType::I32 => Self::I32(Int32Builder::with_capacity(0)),
            ColumnType::I64 => Self::I64(Int64Builder::with_capacity(0)),
            ColumnType::U32 => Self::U32(UInt32Builder::with_capacity(0)),
            ColumnType::U64 => Self::U64(UInt64Builder::with_capacity(0)),
            ColumnType::F32 => Self::F32(Float32Builder::with_capacity(0)),
            ColumnType::F64 => Self::F64(Float64Builder::with_capacity(0)),
            ColumnType::Bool => Self::Bool(BooleanBuilder::with_capacity(0)),
            ColumnType::Str => Self::Str(StringBuilder::with_capacity(0, 0)),
            ColumnType::EnumName(names) => {
                Self::EnumName(Arc::clone(names), StringBuilder::with_capacity(0, 0))
            }
        }
    }

    fn append(&mut self, value: Value, data: &[u8]) {
        match (self, value) {
            (Self::I32(b), Value::Int(v)) => b.append_value(v as i32),
            (Self::I32(b), _) => b.append_null(),
            (Self::I64(b), Value::Int(v)) => b.append_value(v),
            (Self::I64(b), _) => b.append_null(),
            (Self::U32(b), Value::UInt(v)) => b.append_value(v as u32),
            (Self::U32(b), _) => b.append_null(),
            (Self::U64(b), Value::UInt(v)) => b.append_value(v),
            (Self::U64(b), _) => b.append_null(),
            (Self::F32(b), Value::F32(v)) => b.append_value(v),
            (Self::F32(b), _) => b.append_null(),
            (Self::F64(b), Value::F64(v)) => b.append_value(v),
            (Self::F64(b), _) => b.append_null(),
            (Self::Bool(b), Value::Bool(v)) => b.append_value(v),
            (Self::Bool(b), _) => b.append_null(),
            (Self::Str(b), Value::Str { start, end }) => {
                b.append_option(std::str::from_utf8(&data[start..end]).ok());
            }
            (Self::Str(b), _) => b.append_null(),
            (Self::EnumName(names, b), Value::Int(v)) => b.append_option(names.get(&(v as i32))),
            (Self::EnumName(_, b), _) => b.append_null(),
        }
    }

    fn finish(&mut self) -> ArrayRef {
        match self {
            Self::I32(b) => Arc::new(b.finish()),
            Self::I64(b) => Arc::new(b.finish()),
            Self::U32(b) => Arc::new(b.finish()),
            Self::U64(b) => Arc::new(b.finish()),
            Self::F32(b) => Arc::new(b.finish()),
            Self::F64(b) => Arc::new(b.finish()),
            Self::Bool(b) => Arc::new(b.finish()),
            Self::Str(b) | Self::EnumName(_, b) => Arc::new(b.finish()),
        }
    }
}

fn data_type(ty: &ColumnType) -> DataType {
    match ty {
        ColumnType::I32 => DataType::Int32,
        ColumnType::I64 => DataType::Int64,
        ColumnType::U32 => DataType::UInt32,
        ColumnType::U64 => DataType::UInt64,
        ColumnType::F32 => DataType::Float32,
        ColumnType::F64 => DataType::Float64,
        ColumnType::Bool => DataType::Boolean,
        ColumnType::Str | ColumnType::EnumName(_) => DataType::Utf8,
    }
}

struct ListColumns {
    spec: ColumnSpec,
    counts: UInt32Builder,
    cols: Vec<Col>,
    width: usize,
    longest: u32,
}

struct HeldBatch {
    timestamps: Int64Array,
    fixed: Vec<ArrayRef>,
    lists: Vec<(ArrayRef, Vec<ArrayRef>)>,
}

pub struct Table {
    name: String,
    is_child: bool,
    has_parent_index: bool,
    specs: Vec<ColumnSpec>,
    timestamps: Int64Builder,
    log_ns: UInt64Builder,
    publish_ns: UInt64Builder,
    index: UInt32Builder,
    parent_index: UInt32Builder,
    cols: Vec<Col>,
    lists: Vec<ListColumns>,
    list_columns: usize,
    rows: usize,
    total_rows: u64,
    held: Vec<HeldBatch>,
    clock: ElementClock,
    schema: Option<Arc<TopicSchema>>,
}

pub struct FinishedTable {
    pub batches: Vec<ParsedBatch>,
    pub time: Option<Choice>,
    pub cut_lists: Vec<String>,
}

impl Table {
    pub fn new(plan: &TablePlan, name: String) -> Result<Self, SchemaError> {
        let mut table = Self {
            name,
            is_child: plan.parent.is_some(),
            has_parent_index: plan.parent.is_some_and(|parent| parent != 0),
            specs: plan.columns.clone(),
            timestamps: Int64Builder::with_capacity(0),
            log_ns: UInt64Builder::with_capacity(0),
            publish_ns: UInt64Builder::with_capacity(0),
            index: UInt32Builder::with_capacity(0),
            parent_index: UInt32Builder::with_capacity(0),
            cols: plan.columns.iter().map(|c| Col::new(&c.ty)).collect(),
            lists: plan
                .lists
                .iter()
                .map(|spec| ListColumns {
                    spec: spec.clone(),
                    counts: UInt32Builder::with_capacity(0),
                    cols: Vec::new(),
                    width: 0,
                    longest: 0,
                })
                .collect(),
            list_columns: plan.fixed_width(),
            rows: 0,
            total_rows: 0,
            held: Vec::new(),
            clock: ElementClock::new(if plan.parent.is_some() {
                &plan.candidates
            } else {
                &[]
            }),
            schema: None,
        };
        if !table.is_held() {
            table.schema = Some(table.build_schema()?);
        }
        Ok(table)
    }

    fn is_held(&self) -> bool {
        !self.lists.is_empty() || self.clock.has_candidates()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn total_rows(&self) -> u64 {
        self.total_rows
    }

    pub fn append(&mut self, time: MessageTime, scratch: &TableScratch, data: &[u8]) {
        let width = self.cols.len();
        if self.clock.has_candidates() {
            self.clock
                .observe(time.log_ns, time.publish_ns, scratch.rows, |row, slot| {
                    scratch.value(width, row, slot)
                });
        }
        for row in 0..scratch.rows {
            self.timestamps.append_value(time.row_us());
            self.log_ns.append_value(time.log_ns);
            self.publish_ns.append_value(time.publish_ns);
            if self.is_child {
                self.index.append_value(scratch.index[row]);
            }
            if self.has_parent_index {
                self.parent_index.append_value(scratch.parent[row]);
            }
            let cells = &scratch.slots[row * width..(row + 1) * width];
            for (col, value) in self.cols.iter_mut().zip(cells) {
                col.append(*value, data);
            }
        }
        for (list, values) in self.lists.iter_mut().zip(&scratch.lists) {
            let mut start = 0;
            for row in 0..scratch.rows {
                let kept = values.kept[row];
                list.counts.append_value(values.total[row]);
                list.longest = list.longest.max(values.total[row]);
                while list.width < kept && self.list_columns < MAX_COLUMNS {
                    list.width += 1;
                    self.list_columns += 1;
                }
                while list.cols.len() < list.width {
                    let mut col = Col::new(&list.spec.ty);
                    for _ in 0..self.rows + row {
                        col.append(Value::Null, data);
                    }
                    list.cols.push(col);
                }
                for (i, col) in list.cols.iter_mut().enumerate() {
                    let value = if i < kept {
                        values.values[start + i]
                    } else {
                        Value::Null
                    };
                    col.append(value, data);
                }
                start += kept;
            }
        }
        self.rows += scratch.rows;
        self.total_rows += scratch.rows as u64;
    }

    pub fn flush(&mut self, source: SourceId) -> Option<ParsedBatch> {
        if self.rows == 0 {
            return None;
        }
        self.rows = 0;
        let mut fixed: Vec<ArrayRef> = vec![
            Arc::new(self.log_ns.finish()),
            Arc::new(self.publish_ns.finish()),
        ];
        if self.is_child {
            fixed.push(Arc::new(self.index.finish()));
        }
        if self.has_parent_index {
            fixed.push(Arc::new(self.parent_index.finish()));
        }
        fixed.extend(self.cols.iter_mut().map(Col::finish));
        let timestamps = self.timestamps.finish();
        if let Some(schema) = &self.schema {
            return Some(ParsedBatch::new(
                source,
                Arc::clone(schema),
                timestamps,
                fixed,
            ));
        }
        let lists = self
            .lists
            .iter_mut()
            .map(|list| {
                let counts: ArrayRef = Arc::new(list.counts.finish());
                let columns = list.cols.drain(..).map(|mut col| col.finish()).collect();
                (counts, columns)
            })
            .collect();
        self.held.push(HeldBatch {
            timestamps,
            fixed,
            lists,
        });
        None
    }

    pub fn finish(mut self, source: SourceId) -> Result<FinishedTable, SchemaError> {
        let mut batches: Vec<ParsedBatch> = self.flush(source).into_iter().collect();
        let held = std::mem::take(&mut self.held);
        let schema = match &self.schema {
            Some(schema) => Arc::clone(schema),
            None => self.build_schema()?,
        };
        let cut_lists = self
            .lists
            .iter()
            .filter(|list| list.longest as usize > list.width)
            .filter(|list| !matches!(list.spec.ty, ColumnType::EnumName(_)))
            .map(|list| {
                format!(
                    "`{}` has up to {} values; only the first {} are kept",
                    list.spec.name, list.longest, list.width
                )
            })
            .collect();
        let time = (self.is_child && self.total_rows > 0).then(|| self.clock.choose());
        let leading = schema.len()
            - self.specs.len()
            - self.lists.iter().map(|list| 1 + list.width).sum::<usize>();
        for batch in held {
            let rows = batch.timestamps.len();
            let timestamps = match &time {
                Some(Choice::Element(candidate)) => {
                    element_times(candidate, &batch.fixed[leading + candidate.slot])
                }
                _ => batch.timestamps,
            };
            let mut columns = batch.fixed;
            for (list, (counts, values)) in self.lists.iter().zip(batch.lists) {
                let missing = list.width - values.len();
                columns.push(counts);
                columns.extend(values);
                let dtype = data_type(&list.spec.ty);
                columns.extend((0..missing).map(|_| new_null_array(&dtype, rows)));
            }
            batches.push(ParsedBatch::new(
                source,
                Arc::clone(&schema),
                timestamps,
                columns,
            ));
        }
        Ok(FinishedTable {
            batches,
            time,
            cut_lists,
        })
    }

    fn build_schema(&self) -> Result<Arc<TopicSchema>, SchemaError> {
        let mut names = HashSet::new();
        let mut fields = Vec::new();
        let mut push = |name: &str, dtype: DataType, unit: Option<&str>| {
            let mut unique = name.to_owned();
            let mut n = 2;
            while !names.insert(unique.clone()) {
                unique = format!("{name}#{n}");
                n += 1;
            }
            fields.push(FieldSchema::new(unique, dtype, unit, 1.0)?);
            Ok::<(), SchemaError>(())
        };
        push("_log_time_ns", DataType::UInt64, Some("ns"))?;
        push("_publish_time_ns", DataType::UInt64, Some("ns"))?;
        if self.is_child {
            push("_index", DataType::UInt32, None)?;
        }
        if self.has_parent_index {
            push("_parent_index", DataType::UInt32, None)?;
        }
        for spec in &self.specs {
            push(&spec.name, data_type(&spec.ty), spec.unit)?;
        }
        for list in &self.lists {
            push(&format!("{}.count", list.spec.name), DataType::UInt32, None)?;
            for index in 0..list.width.min(MAX_LIST_COLUMNS) {
                push(
                    &format!("{}[{index}]", list.spec.name),
                    data_type(&list.spec.ty),
                    None,
                )?;
            }
        }
        TopicSchema::new(self.name.clone(), fields).map(Arc::new)
    }
}

fn element_times(candidate: &Candidate, column: &ArrayRef) -> Int64Array {
    if let Some(values) = column.as_any().downcast_ref::<Int64Array>() {
        return values.unary(|value| candidate.to_us(value));
    }
    let values = column
        .as_any()
        .downcast_ref::<UInt64Array>()
        .expect("time candidates are 64-bit integers");
    values.unary(|value| candidate.to_us(value as i64))
}
