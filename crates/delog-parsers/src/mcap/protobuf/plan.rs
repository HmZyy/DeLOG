use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use prost_reflect::{EnumDescriptor, FieldDescriptor, Kind, MessageDescriptor};

use super::decode::Value;
use super::element_time::Candidate;

pub const MAX_COLUMNS: usize = 1024;
pub const MAX_CHILD_TOPICS: usize = 64;
const MAX_DEPTH: usize = 32;
const MAX_NOTED_FIELDS: usize = 8;

#[derive(Debug, Clone)]
pub enum ColumnType {
    I32,
    I64,
    U32,
    U64,
    F32,
    F64,
    Bool,
    Str,
    EnumName(Arc<HashMap<i32, String>>),
}

#[derive(Debug, Clone)]
pub struct ColumnSpec {
    pub name: String,
    pub ty: ColumnType,
    pub unit: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    Int32,
    Int64,
    Uint32,
    Uint64,
    Sint32,
    Sint64,
    Fixed32,
    Fixed64,
    Sfixed32,
    Sfixed64,
    Float,
    Double,
    Bool,
    Str,
    Bytes,
    Enum,
}

#[derive(Debug, Default)]
pub struct MessageNode {
    pub fields: Vec<FieldNode>,
    pub defaults: Vec<(usize, Value)>,
}

#[derive(Debug)]
pub struct FieldNode {
    pub number: u32,
    pub clears: Vec<Range<usize>>,
    pub action: Action,
}

#[derive(Debug)]
pub enum Action {
    Scalar { slot: usize, scalar: Scalar },
    Time { slot: usize },
    Message { node: MessageNode, group: bool },
    List { list: usize, scalar: Scalar },
    Rows { table: usize, group: bool },
}

#[derive(Debug)]
pub struct TablePlan {
    pub path: String,
    pub parent: Option<usize>,
    pub columns: Vec<ColumnSpec>,
    pub lists: Vec<ColumnSpec>,
    pub candidates: Vec<Candidate>,
    pub node: MessageNode,
}

impl TablePlan {
    pub fn fixed_width(&self) -> usize {
        self.columns.len() + self.lists.len()
    }
}

#[derive(Debug)]
pub struct MessagePlan {
    pub tables: Vec<TablePlan>,
    pub limits: Vec<String>,
}

impl MessageNode {
    pub fn field(&self, number: u32) -> Option<&FieldNode> {
        self.fields
            .binary_search_by_key(&number, |f| f.number)
            .ok()
            .map(|index| &self.fields[index])
    }
}

pub fn plan(message: &MessageDescriptor) -> MessagePlan {
    let mut planner = Planner::default();
    planner.table(message, String::new(), None);
    let limits = [
        (planner.recursive, "recursive field(s) not expanded"),
        (planner.too_deep, "field(s) nested too deeply"),
        (planner.too_wide, "field(s) beyond the 1024-column limit"),
        (
            planner.too_many,
            "repeated field(s) beyond the 64-topic limit",
        ),
    ]
    .into_iter()
    .filter(|(cut, _)| cut.count > 0)
    .map(|(cut, what)| format!("{} {what}: {}", cut.count, cut.names()))
    .collect();
    MessagePlan {
        tables: planner.tables,
        limits,
    }
}

#[derive(Default)]
struct Cut {
    count: usize,
    fields: Vec<String>,
}

impl Cut {
    fn add(&mut self, path: &str) {
        self.count += 1;
        if self.fields.len() < MAX_NOTED_FIELDS {
            self.fields.push(format!("`{path}`"));
        }
    }

    fn names(&self) -> String {
        let more = if self.count > self.fields.len() {
            ", ..."
        } else {
            ""
        };
        format!("{}{more}", self.fields.join(", "))
    }
}

#[derive(Default)]
struct Planner {
    tables: Vec<TablePlan>,
    stack: Vec<String>,
    recursive: Cut,
    too_deep: Cut,
    too_wide: Cut,
    too_many: Cut,
}

impl Planner {
    fn table(&mut self, message: &MessageDescriptor, path: String, parent: Option<usize>) -> usize {
        let table = self.tables.len();
        self.tables.push(TablePlan {
            path,
            parent,
            columns: Vec::new(),
            lists: Vec::new(),
            candidates: Vec::new(),
            node: MessageNode::default(),
        });
        let node = self.message(table, message, "", 0);
        self.tables[table].node = node;
        table
    }

    fn message(
        &mut self,
        table: usize,
        message: &MessageDescriptor,
        prefix: &str,
        level: usize,
    ) -> MessageNode {
        self.stack.push(message.full_name().to_owned());
        let mut node = MessageNode::default();
        let mut oneofs: HashMap<String, Vec<(usize, Range<usize>)>> = HashMap::new();
        for field in message.fields() {
            let path = join(prefix, field.name());
            let start = self.tables[table].columns.len();
            let Some(action) = self.field(
                table,
                &field,
                &path,
                level,
                message.is_map_entry(),
                &mut node,
            ) else {
                continue;
            };
            let slots = start..self.tables[table].columns.len();
            if let Some(oneof) = field.containing_oneof()
                && !oneof.is_synthetic()
            {
                oneofs
                    .entry(oneof.name().to_owned())
                    .or_default()
                    .push((node.fields.len(), slots));
            }
            node.fields.push(FieldNode {
                number: field.number(),
                clears: Vec::new(),
                action,
            });
        }
        for members in oneofs.into_values() {
            for (index, _) in &members {
                node.fields[*index].clears = members
                    .iter()
                    .filter(|(other, slots)| other != index && !slots.is_empty())
                    .map(|(_, slots)| slots.clone())
                    .collect();
            }
        }
        node.fields.sort_by_key(|f| f.number);
        node.fields.dedup_by_key(|f| f.number);
        self.stack.pop();
        node
    }

    fn field(
        &mut self,
        table: usize,
        field: &FieldDescriptor,
        path: &str,
        level: usize,
        in_map_entry: bool,
        owner: &mut MessageNode,
    ) -> Option<Action> {
        let repeated = field.is_list() || field.is_map();
        let Kind::Message(message) = field.kind() else {
            return self.scalar(table, field, path, level, in_map_entry, owner);
        };
        if let Some(time) = well_known_time(&message)
            && !repeated
        {
            let slot = self.column(table, path, ColumnType::I64, Some("ns"))?;
            if time == WellKnownTime::Timestamp && level < 2 {
                self.tables[table]
                    .candidates
                    .push(Candidate::new(slot, path, 1));
            }
            return Some(Action::Time { slot });
        }
        if self.stack.iter().any(|name| name == message.full_name()) {
            self.recursive.add(&self.full_path(table, path));
            return None;
        }
        if self.stack.len() >= MAX_DEPTH {
            self.too_deep.add(&self.full_path(table, path));
            return None;
        }
        let group = field.is_group();
        if repeated {
            if self.tables.len() > MAX_CHILD_TOPICS {
                self.too_many.add(&self.full_path(table, path));
                return None;
            }
            let child = self.table(&message, self.full_path(table, path), Some(table));
            return Some(Action::Rows {
                table: child,
                group,
            });
        }
        if self.is_full(table) {
            self.too_wide.add(&self.full_path(table, path));
            return None;
        }
        let start = self.tables[table].columns.len();
        let mut node = self.message(table, &message, path, level + 1);
        if self.tables[table].columns.len() == start
            && let Some(slot) = self.column(table, path, ColumnType::Bool, None)
        {
            node.defaults.push((slot, Value::Bool(true)));
        }
        Some(Action::Message { node, group })
    }

    fn scalar(
        &mut self,
        table: usize,
        field: &FieldDescriptor,
        path: &str,
        level: usize,
        in_map_entry: bool,
        owner: &mut MessageNode,
    ) -> Option<Action> {
        let (scalar, ty, default) = scalar_kind(&field.kind());
        let name = if scalar == Scalar::Bytes {
            format!("{path}.size_bytes")
        } else {
            path.to_owned()
        };
        let names = match field.kind() {
            Kind::Enum(desc) => Some(enum_names(&desc)),
            _ => None,
        };
        if field.is_list() {
            let needed = if names.is_some() { 2 } else { 1 };
            if !self.has_room(table, needed) {
                self.too_wide.add(&self.full_path(table, path));
                return None;
            }
            let lists = &mut self.tables[table].lists;
            let list = lists.len();
            lists.push(ColumnSpec {
                name,
                ty,
                unit: None,
            });
            if let Some(names) = names {
                lists.push(ColumnSpec {
                    name: format!("{path}_name"),
                    ty: ColumnType::EnumName(names),
                    unit: None,
                });
            }
            return Some(Action::List { list, scalar });
        }
        if names.is_some() && !self.has_room(table, 2) {
            self.too_wide.add(&self.full_path(table, path));
            return None;
        }
        let is_wide_int = matches!(ty, ColumnType::I64 | ColumnType::U64);
        let slot = self.column(table, &name, ty, None)?;
        if let Some(names) = names {
            self.column(
                table,
                &format!("{path}_name"),
                ColumnType::EnumName(names),
                None,
            )?;
        }
        if is_wide_int
            && scalar != Scalar::Bytes
            && level < 2
            && let Some(scale) = time_scale(field.name())
        {
            self.tables[table]
                .candidates
                .push(Candidate::new(slot, path, scale));
        }
        if in_map_entry || !field.supports_presence() {
            owner.defaults.push((slot, default));
            if scalar == Scalar::Enum {
                owner.defaults.push((slot + 1, default));
            }
        }
        Some(Action::Scalar { slot, scalar })
    }

    fn column(
        &mut self,
        table: usize,
        name: &str,
        ty: ColumnType,
        unit: Option<&'static str>,
    ) -> Option<usize> {
        if self.is_full(table) {
            self.too_wide.add(&self.full_path(table, name));
            return None;
        }
        let columns = &mut self.tables[table].columns;
        columns.push(ColumnSpec {
            name: name.to_owned(),
            ty,
            unit,
        });
        Some(columns.len() - 1)
    }

    fn has_room(&self, table: usize, columns: usize) -> bool {
        self.tables[table].fixed_width() + columns <= MAX_COLUMNS
    }

    fn is_full(&self, table: usize) -> bool {
        !self.has_room(table, 1)
    }

    fn full_path(&self, table: usize, path: &str) -> String {
        join(&self.tables[table].path, path)
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WellKnownTime {
    Timestamp,
    Duration,
}

fn well_known_time(message: &MessageDescriptor) -> Option<WellKnownTime> {
    let time = match message.full_name() {
        "google.protobuf.Timestamp" => WellKnownTime::Timestamp,
        "google.protobuf.Duration" => WellKnownTime::Duration,
        _ => return None,
    };
    let is = |number, kind: Kind| {
        message
            .get_field(number)
            .is_some_and(|f| f.kind() == kind && !f.is_list())
    };
    (is(1, Kind::Int64) && is(2, Kind::Int32)).then_some(time)
}

fn time_scale(name: &str) -> Option<i64> {
    [("_ns", 1), ("_us", 1_000), ("_ms", 1_000_000)]
        .into_iter()
        .find(|(suffix, _)| name.ends_with(suffix))
        .map(|(_, scale)| scale)
}

fn enum_names(desc: &EnumDescriptor) -> Arc<HashMap<i32, String>> {
    let mut names = HashMap::new();
    for value in desc.values() {
        names
            .entry(value.number())
            .or_insert_with(|| value.name().to_owned());
    }
    Arc::new(names)
}

fn scalar_kind(kind: &Kind) -> (Scalar, ColumnType, Value) {
    match kind {
        Kind::Int32 => (Scalar::Int32, ColumnType::I32, Value::Int(0)),
        Kind::Sint32 => (Scalar::Sint32, ColumnType::I32, Value::Int(0)),
        Kind::Sfixed32 => (Scalar::Sfixed32, ColumnType::I32, Value::Int(0)),
        Kind::Int64 => (Scalar::Int64, ColumnType::I64, Value::Int(0)),
        Kind::Sint64 => (Scalar::Sint64, ColumnType::I64, Value::Int(0)),
        Kind::Sfixed64 => (Scalar::Sfixed64, ColumnType::I64, Value::Int(0)),
        Kind::Uint32 => (Scalar::Uint32, ColumnType::U32, Value::UInt(0)),
        Kind::Fixed32 => (Scalar::Fixed32, ColumnType::U32, Value::UInt(0)),
        Kind::Uint64 => (Scalar::Uint64, ColumnType::U64, Value::UInt(0)),
        Kind::Fixed64 => (Scalar::Fixed64, ColumnType::U64, Value::UInt(0)),
        Kind::Float => (Scalar::Float, ColumnType::F32, Value::F32(0.0)),
        Kind::Double => (Scalar::Double, ColumnType::F64, Value::F64(0.0)),
        Kind::Bool => (Scalar::Bool, ColumnType::Bool, Value::Bool(false)),
        Kind::String => (
            Scalar::Str,
            ColumnType::Str,
            Value::Str { start: 0, end: 0 },
        ),
        Kind::Bytes | Kind::Message(_) => (Scalar::Bytes, ColumnType::U64, Value::UInt(0)),
        Kind::Enum(desc) => (
            Scalar::Enum,
            ColumnType::I32,
            Value::Int(i64::from(desc.default_value().number())),
        ),
    }
}
