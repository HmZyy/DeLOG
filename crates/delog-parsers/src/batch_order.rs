use arrow::array::{Array, ArrayRef, Int64Array, UInt32Array};
use arrow::compute::take;
use arrow::error::ArrowError;

pub(crate) fn is_sorted(timestamps: &Int64Array) -> bool {
    timestamps
        .values()
        .windows(2)
        .all(|pair| pair[0] <= pair[1])
}

pub(crate) fn sort_by_time(
    timestamps: &Int64Array,
    columns: &[ArrayRef],
) -> Result<(Int64Array, Vec<ArrayRef>), ArrowError> {
    let len = timestamps.len();
    let mut indices: Vec<u32> = (0..len as u32).collect();

    indices.sort_by_key(|&i| (timestamps.value(i as usize), i));

    let indices = UInt32Array::from(indices);

    let sorted = take(timestamps, &indices, None)?
        .as_any()
        .downcast_ref::<Int64Array>()
        .expect("take preserves Int64")
        .clone();
    let sorted_columns = columns
        .iter()
        .map(|column| take(column.as_ref(), &indices, None))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((sorted, sorted_columns))
}
