use std::collections::BTreeSet;

use prost::encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field};

use super::plan::{Action, FieldNode, MessageNode, MessagePlan, Scalar, TablePlan};

pub const MAX_LIST_COLUMNS: usize = 256;
const MIN_CELL_BUDGET: usize = 1 << 20;
const CELLS_PER_BYTE: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    UInt(u64),
    F32(f32),
    F64(f64),
    Bool(bool),
    Str { start: usize, end: usize },
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("{0}")]
    Wire(#[from] prost::DecodeError),
    #[error("a field runs past the end of its message")]
    Truncated,
    #[error("field {0} has a wire type that does not match the schema")]
    WireType(u32),
    #[error("field {0} is not valid UTF-8")]
    Utf8(u32),
    #[error("unexpected end of group")]
    Group,
    #[error("it expands to too many values")]
    TooLarge,
}

#[derive(Debug, Default)]
pub struct ListScratch {
    pub values: Vec<Value>,
    pub kept: Vec<usize>,
    pub total: Vec<u32>,
}

#[derive(Debug, Default)]
pub struct TableScratch {
    pub rows: usize,
    pub slots: Vec<Value>,
    pub index: Vec<u32>,
    pub parent: Vec<u32>,
    pub lists: Vec<ListScratch>,
}

impl TableScratch {
    fn clear(&mut self) {
        self.rows = 0;
        self.slots.clear();
        self.index.clear();
        self.parent.clear();
        for list in &mut self.lists {
            list.values.clear();
            list.kept.clear();
            list.total.clear();
        }
    }

    pub fn value(&self, width: usize, row: usize, slot: usize) -> Value {
        self.slots[row * width + slot]
    }

    fn push_row(&mut self, plan: &TablePlan, parent_row: u32) -> usize {
        let index = match self.parent.last() {
            Some(&last) if last == parent_row => self.index[self.rows - 1] + 1,
            _ => 0,
        };
        self.index.push(index);
        self.parent.push(parent_row);
        let base = self.slots.len();
        self.slots.resize(base + plan.columns.len(), Value::Null);
        for list in &mut self.lists {
            list.kept.push(0);
            list.total.push(0);
        }
        self.rows += 1;
        base
    }
}

#[derive(Debug, Default)]
pub struct Scratch {
    pub tables: Vec<TableScratch>,
    pub out_of_range_times: BTreeSet<(usize, usize)>,
    cells_left: usize,
}

impl Scratch {
    pub fn new(plan: &MessagePlan) -> Self {
        let tables = plan
            .tables
            .iter()
            .map(|table| TableScratch {
                lists: table.lists.iter().map(|_| ListScratch::default()).collect(),
                ..TableScratch::default()
            })
            .collect();
        Self {
            tables,
            ..Self::default()
        }
    }

    pub fn decode(&mut self, plan: &MessagePlan, data: &[u8]) -> Result<(), DecodeError> {
        for table in &mut self.tables {
            table.clear();
        }
        self.cells_left = MIN_CELL_BUDGET.saturating_add(data.len().saturating_mul(CELLS_PER_BYTE));
        let mut walker = Walker {
            plan,
            data,
            scratch: self,
        };
        walker.row(0, 0, 0, data.len(), None).map(|_| ())
    }

    fn spend(&mut self, cells: usize) -> Result<(), DecodeError> {
        self.cells_left = self
            .cells_left
            .checked_sub(cells)
            .ok_or(DecodeError::TooLarge)?;
        Ok(())
    }
}

struct Walker<'a> {
    plan: &'a MessagePlan,
    data: &'a [u8],
    scratch: &'a mut Scratch,
}

#[derive(Clone, Copy)]
struct Row {
    table: usize,
    base: usize,
    number: u32,
}

impl<'a> Walker<'a> {
    fn row(
        &mut self,
        table: usize,
        parent_row: u32,
        pos: usize,
        end: usize,
        group: Option<u32>,
    ) -> Result<usize, DecodeError> {
        let plan = &self.plan.tables[table];
        self.scratch.spend(plan.fixed_width() + 1)?;
        let rows = &mut self.scratch.tables[table];
        let number = u32::try_from(rows.rows).map_err(|_| DecodeError::TooLarge)?;
        let base = rows.push_row(plan, parent_row);
        let row = Row {
            table,
            base,
            number,
        };
        self.message(&plan.node, row, pos, end, group)
    }

    fn message(
        &mut self,
        node: &'a MessageNode,
        row: Row,
        mut pos: usize,
        end: usize,
        group: Option<u32>,
    ) -> Result<usize, DecodeError> {
        for &(slot, value) in &node.defaults {
            let cell = &mut self.scratch.tables[row.table].slots[row.base + slot];
            if *cell == Value::Null {
                *cell = value;
            }
        }
        while pos < end {
            let (number, wire) = self.take(&mut pos, end, |buf| decode_key(buf))?;
            if wire == WireType::EndGroup {
                return if group == Some(number) {
                    Ok(pos)
                } else {
                    Err(DecodeError::Group)
                };
            }
            match node.field(number) {
                Some(field) => pos = self.field(field, row, wire, pos, end)?,
                None => self.take(&mut pos, end, |buf| {
                    skip_field(wire, number, buf, DecodeContext::default())
                })?,
            }
        }
        if group.is_some() {
            return Err(DecodeError::Group);
        }
        Ok(pos)
    }

    fn field(
        &mut self,
        field: &'a FieldNode,
        row: Row,
        wire: WireType,
        mut pos: usize,
        end: usize,
    ) -> Result<usize, DecodeError> {
        for clear in &field.clears {
            let slots = &mut self.scratch.tables[row.table].slots;
            slots[row.base + clear.start..row.base + clear.end].fill(Value::Null);
        }
        match &field.action {
            Action::Scalar { slot, scalar } => {
                let value = self.scalar(*scalar, field.number, wire, &mut pos, end)?;
                self.set(row, *slot, value);
                if *scalar == Scalar::Enum {
                    self.set(row, slot + 1, value);
                }
                Ok(pos)
            }
            Action::Time { slot } => {
                let stop = self.delimited(field.number, wire, &mut pos, end)?;
                let value = self.time(pos, stop)?;
                if value.is_none() {
                    self.scratch.out_of_range_times.insert((row.table, *slot));
                }
                self.set(row, *slot, value.map_or(Value::Null, Value::Int));
                Ok(stop)
            }
            Action::Message { node, group } => self.nested(
                field.number,
                wire,
                pos,
                end,
                *group,
                |walker, pos, end, group| walker.message(node, row, pos, end, group),
            ),
            Action::Rows { table, group } => self.nested(
                field.number,
                wire,
                pos,
                end,
                *group,
                |walker, pos, end, group| walker.row(*table, row.number, pos, end, group),
            ),
            Action::List { list, scalar } => {
                let packable = !matches!(scalar, Scalar::Str | Scalar::Bytes);
                if packable && wire == WireType::LengthDelimited {
                    let stop = self.delimited(field.number, wire, &mut pos, end)?;
                    while pos < stop {
                        let value =
                            self.scalar(*scalar, field.number, wire_type(*scalar), &mut pos, stop)?;
                        self.push(row, *list, *scalar, value)?;
                    }
                } else {
                    let value = self.scalar(*scalar, field.number, wire, &mut pos, end)?;
                    self.push(row, *list, *scalar, value)?;
                }
                Ok(pos)
            }
        }
    }

    fn nested(
        &mut self,
        number: u32,
        wire: WireType,
        mut pos: usize,
        end: usize,
        group: bool,
        read: impl FnOnce(&mut Self, usize, usize, Option<u32>) -> Result<usize, DecodeError>,
    ) -> Result<usize, DecodeError> {
        if group {
            if wire != WireType::StartGroup {
                return Err(DecodeError::WireType(number));
            }
            return read(self, pos, end, Some(number));
        }
        let stop = self.delimited(number, wire, &mut pos, end)?;
        read(self, pos, stop, None)
    }

    fn set(&mut self, row: Row, slot: usize, value: Value) {
        self.scratch.tables[row.table].slots[row.base + slot] = value;
    }

    fn push(
        &mut self,
        row: Row,
        list: usize,
        scalar: Scalar,
        value: Value,
    ) -> Result<(), DecodeError> {
        let lists = if scalar == Scalar::Enum { 2 } else { 1 };
        for list in list..list + lists {
            let list = &mut self.scratch.tables[row.table].lists[list];
            let total = list.total.last_mut().expect("a row is open");
            *total = total.saturating_add(1);
            let kept = list.kept.last_mut().expect("a row is open");
            if *kept < MAX_LIST_COLUMNS {
                *kept += 1;
                list.values.push(value);
                self.scratch.spend(1)?;
            }
        }
        Ok(())
    }

    fn time(&mut self, mut pos: usize, end: usize) -> Result<Option<i64>, DecodeError> {
        let (mut seconds, mut nanos) = (0i64, 0i64);
        while pos < end {
            let (number, wire) = self.take(&mut pos, end, |buf| decode_key(buf))?;
            match number {
                1 | 2 if wire != WireType::Varint => return Err(DecodeError::WireType(number)),
                1 => seconds = self.take(&mut pos, end, |buf| decode_varint(buf))? as i64,
                2 => nanos = i64::from(self.take(&mut pos, end, |buf| decode_varint(buf))? as i32),
                _ => self.take(&mut pos, end, |buf| {
                    skip_field(wire, number, buf, DecodeContext::default())
                })?,
            }
        }
        Ok(seconds
            .checked_mul(1_000_000_000)
            .and_then(|ns| ns.checked_add(nanos)))
    }

    fn scalar(
        &mut self,
        scalar: Scalar,
        number: u32,
        wire: WireType,
        pos: &mut usize,
        end: usize,
    ) -> Result<Value, DecodeError> {
        if wire != wire_type(scalar) {
            return Err(DecodeError::WireType(number));
        }
        Ok(match scalar {
            Scalar::Int32 | Scalar::Enum => Value::Int(i64::from(self.varint(pos, end)? as i32)),
            Scalar::Int64 => Value::Int(self.varint(pos, end)? as i64),
            Scalar::Uint32 => Value::UInt(u64::from(self.varint(pos, end)? as u32)),
            Scalar::Uint64 => Value::UInt(self.varint(pos, end)?),
            Scalar::Sint32 => {
                let raw = self.varint(pos, end)? as u32;
                Value::Int(i64::from((raw >> 1) as i32 ^ -((raw & 1) as i32)))
            }
            Scalar::Sint64 => {
                let raw = self.varint(pos, end)?;
                Value::Int((raw >> 1) as i64 ^ -((raw & 1) as i64))
            }
            Scalar::Bool => Value::Bool(self.varint(pos, end)? != 0),
            Scalar::Fixed32 => Value::UInt(u64::from(u32::from_le_bytes(self.fixed(pos, end)?))),
            Scalar::Sfixed32 => Value::Int(i64::from(i32::from_le_bytes(self.fixed(pos, end)?))),
            Scalar::Float => Value::F32(f32::from_le_bytes(self.fixed(pos, end)?)),
            Scalar::Fixed64 => Value::UInt(u64::from_le_bytes(self.fixed(pos, end)?)),
            Scalar::Sfixed64 => Value::Int(i64::from_le_bytes(self.fixed(pos, end)?)),
            Scalar::Double => Value::F64(f64::from_le_bytes(self.fixed(pos, end)?)),
            Scalar::Bytes => {
                let stop = self.delimited(number, wire, pos, end)?;
                let size = stop - *pos;
                *pos = stop;
                Value::UInt(size as u64)
            }
            Scalar::Str => {
                let stop = self.delimited(number, wire, pos, end)?;
                let start = std::mem::replace(pos, stop);
                if std::str::from_utf8(&self.data[start..stop]).is_err() {
                    return Err(DecodeError::Utf8(number));
                }
                Value::Str { start, end: stop }
            }
        })
    }

    fn varint(&self, pos: &mut usize, end: usize) -> Result<u64, DecodeError> {
        self.take(pos, end, |buf| decode_varint(buf))
    }

    fn fixed<const N: usize>(&self, pos: &mut usize, end: usize) -> Result<[u8; N], DecodeError> {
        let bytes = self.data[*pos..end]
            .first_chunk::<N>()
            .ok_or(DecodeError::Truncated)?;
        *pos += N;
        Ok(*bytes)
    }

    fn delimited(
        &self,
        number: u32,
        wire: WireType,
        pos: &mut usize,
        end: usize,
    ) -> Result<usize, DecodeError> {
        if wire != WireType::LengthDelimited {
            return Err(DecodeError::WireType(number));
        }
        let len = usize::try_from(self.varint(pos, end)?).map_err(|_| DecodeError::Truncated)?;
        pos.checked_add(len)
            .filter(|stop| *stop <= end)
            .ok_or(DecodeError::Truncated)
    }

    fn take<T>(
        &self,
        pos: &mut usize,
        end: usize,
        read: impl FnOnce(&mut &[u8]) -> Result<T, prost::DecodeError>,
    ) -> Result<T, DecodeError> {
        let mut buf = &self.data[*pos..end];
        let value = read(&mut buf)?;
        *pos = end - buf.len();
        Ok(value)
    }
}

fn wire_type(scalar: Scalar) -> WireType {
    match scalar {
        Scalar::Int32
        | Scalar::Int64
        | Scalar::Uint32
        | Scalar::Uint64
        | Scalar::Sint32
        | Scalar::Sint64
        | Scalar::Bool
        | Scalar::Enum => WireType::Varint,
        Scalar::Fixed32 | Scalar::Sfixed32 | Scalar::Float => WireType::ThirtyTwoBit,
        Scalar::Fixed64 | Scalar::Sfixed64 | Scalar::Double => WireType::SixtyFourBit,
        Scalar::Str | Scalar::Bytes => WireType::LengthDelimited,
    }
}
