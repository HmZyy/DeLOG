use delog_core::diagnostics::Diag;

pub fn is_ros2(message_encoding: &str, schema_encoding: &str) -> bool {
    message_encoding == "cdr" && matches!(schema_encoding, "ros2msg" | "ros2idl")
}

pub fn unsupported(topic: &str, schema_name: &str, schema_encoding: &str) -> Diag {
    Diag::warning(
        "mcap-ros2-unsupported",
        format!(
            "channel `{topic}` is ROS 2 (schema `{schema_name}`, {schema_encoding}): recognized but not supported yet; skipped"
        ),
    )
}
