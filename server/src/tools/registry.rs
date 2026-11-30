use serde_json::{json, Map, Value};
use std::{borrow::Cow, sync::LazyLock};

pub const START_THREAD_TITLE_MAX_LENGTH: usize = 120;
pub const START_THREAD_DESCRIPTION_MAX_LENGTH: usize = 600;
pub const TREE_MAX_DEPTH_MIN: usize = 1;
pub const TREE_MAX_DEPTH_MAX: usize = 4;
pub const TREE_MAX_RESULTS_MIN: usize = 1;
pub const TREE_MAX_RESULTS_MAX: usize = 1000;
pub const SEARCH_MAX_RESULTS_MIN: usize = 1;
pub const SEARCH_MAX_RESULTS_MAX: usize = 200;
pub const WEB_QUERY_MAX_LEN: usize = 600;
pub const WEB_QUERY_MAX_WORDS: usize = 75;
pub const WEB_IMAGES_QUERY_MAX_LEN: usize = 400;
pub const WEB_IMAGES_QUERY_MAX_WORDS: usize = 50;
pub const WEB_SEARCH_MAX_RESULTS_MIN: usize = 1;
pub const WEB_SEARCH_MAX_RESULTS_MAX: usize = 20;
pub const WEB_SEARCH_MAX_RESULTS_DEFAULT: usize = 10;
pub const WEB_IMAGES_MAX_RESULTS_MAX: usize = 12;
pub const WEB_IMAGES_MAX_RESULTS_DEFAULT: usize = 6;
pub const WEB_OUTPUT_BYTES_MIN: usize = 64;
pub const WEB_OUTPUT_BYTES_MAX: usize = 524_288;
pub const WEB_OUTPUT_BYTES_DEFAULT: usize = 64 * 1024;

pub const FILES_MAX_RESULTS_DEFAULT: usize = 50;

#[derive(Clone, Copy)]
pub struct ToolDefinition {
    pub name: &'static str,
    description: &'static str,
    pub mutative: bool,
}

impl ToolDefinition {
    /// Tool description exposed to models and MCP clients. `shell` resolves
    /// dynamically so installing a Windows POSIX shell updates the dialect
    /// without restarting Squire.
    pub fn description(&self) -> Cow<'static, str> {
        if self.name == "shell" {
            Cow::Owned(crate::shell::tool_description())
        } else {
            Cow::Borrowed(self.description)
        }
    }

    /// Whether the tool reaches beyond this computer's own resources.
    pub fn open_world(&self) -> bool {
        matches!(
            self.name,
            "shell" | "web_search" | "web_search_images" | "fetch_page"
        )
    }

    pub fn input_schema(&self) -> Map<String, Value> {
        let mut schema = base_schema(self.name);
        if self.name != "start_thread" {
            schema["properties"]
                .as_object_mut()
                .expect("properties must be object")
                .insert("thread_id".into(), string());
            schema["required"]
                .as_array_mut()
                .expect("required must be array")
                .push(json!("thread_id"));
        }
        schema
    }

    /// Schema for Squire's own agent: no `thread_id`, because the executor
    /// receives the Conversation context directly (plan 008).
    pub fn agent_schema(&self) -> Map<String, Value> {
        base_schema(self.name)
    }
}

static DEFINITIONS: LazyLock<Vec<ToolDefinition>> = LazyLock::new(|| {
    vec![
        tool("start_thread", "Start a Squire thread. Called only once, not before each tool call. `description` should summarize the task at hand; it is used to surface relevant Plugin Action sets.", false),
        tool("ping", "Simple test tool to confirm the server is working.", false),
        tool("multi_tool_use_parallel", "Run multiple Squire tools in parallel. Each call may include an arguments object for that tool's parameters.", true),
        tool("shell", "", true),
        tool("edit_files", "Apply exact text replacements across existing files.", true),
        tool("write_files", "Write complete UTF-8 content to one or more files.", true),
        tool(
            "delete",
            "Move existing files or directories to the system trash (the Recycle Bin on Windows), \
             where they can be restored. On Android, which has no trash, they are deleted permanently.",
            true,
        ),
        tool("read_files", "Read UTF-8 text files from Squire roots. Each returned line is prefixed with its 1-indexed line number and a tab (`1\\t...`), and each file includes `total_lines` when within the scan cap. Files exceeding the configured read budget return a marked, truncated prefix rather than an error. Optionally pass start and end line numbers (1-indexed, inclusive) to select a range.", false),
        tool("search_files", "Search visible path names across Squire roots. Optionally narrow with an `in` path.", false),
        tool("search_file_contents", "Search file contents (source code, config, docs) across Squire roots with case-insensitive regex. Use this to find where a symbol, string, or pattern appears in the codebase. Optionally narrow with an `in` path.", false),
        tool("check_job", "Check on a background job. Returns its result if it has finished, waiting briefly for it to finish if it is still running. Long-running `shell` commands (including `squire action` pipelines) are automatically promoted to background jobs when they outlast the foreground wait.", false),
        tool("cancel_job", "Stop a running background job promoted from `shell`.", true),
        tool("get_file_tree", "Get a capped directory tree for a visible directory. Defaults to depth 2.", false),
        tool("use_skills", "Expand skills into agent-ready context.", false),
        tool("read_skill_resources", "Read files inside skill directories.", false),
        tool("web_search", "Search the public web. Returns result titles, URLs, and snippets.", false),
        tool("web_search_images", "Search the public web for images. Returns the fetched images, their URLs and their source pages.", false),
        tool("fetch_page", "Fetch a public HTTPS page and return its readable text. Does not execute page scripts or open a visible browser.", false),
        tool("list_routine_events", "List installed event-capable plugins, whether each is connected, their event types, filter fields, operators, allowed values, `continuesPer` subject label, and polling interval bounds.", false),
        tool("create_routine", "Create a routine that runs automatically on a schedule, plugin event, or app launch. The `instruction` is everything a run knows (plus the firing event payload for event triggers): a `separate` conversation never sees the chat the routine was made in, so include any specific repository, inbox, branch, or output format the user named in the instruction itself. Event filters are optional—only filter on fields the user specified (for example, if no repo was named, omit the `repo` filter so all watched repositories trigger and each run reads the repo from the event payload). Use `conversation: \"ongoing\"` for recurring summaries, digests, and check-ins or whenever later runs benefit from earlier runs' context (e.g. a weekday inbox summary of what changed since yesterday); use `\"separate\"` when each occasion or event subject stands alone (e.g. reviewing each pull request or triaging each CI failure, where another event on the same subject continues that subject's conversation). Both `conversation` and `read_only` are fixed at creation and cannot be changed later; ask before creating when the user's goal or desired action is genuinely vague (e.g. \"watch my PRs\"), otherwise create the routine directly when the trigger, action, and whether it makes changes are clear.", true),
        tool("update_routine", "Update a routine's name, instruction, model, triggers (`add_triggers`, `remove_trigger_ids`), or run an action (`pause`, `resume`, `archive`, `unarchive`, `run_now`). Pass `routine_id` or `\"current\"` inside any turn of a routine conversation. `conversation` and `read_only` cannot be changed; to change either, create a new routine and archive this one.", true),
        tool("get_routines", "List routine summaries (`state`: `active`, `archived`, or `all`, optional `query` and `limit`), or inspect one routine in detail with its instruction, triggers, and recent runs (conversation ids and outcomes) by passing `routine_id` or `\"current\"`.", false),
    ]
});

const fn tool(name: &'static str, description: &'static str, mutative: bool) -> ToolDefinition {
    ToolDefinition {
        name,
        description,
        mutative,
    }
}

pub fn definitions() -> &'static [ToolDefinition] {
    DEFINITIONS.as_slice()
}

pub fn definition(name: &str) -> Option<ToolDefinition> {
    DEFINITIONS
        .iter()
        .copied()
        .find(|definition| definition.name == name)
}

pub fn schema(name: &str) -> Map<String, Value> {
    definition(name)
        .map(|definition| definition.input_schema())
        .unwrap_or_else(|| object([], []))
}

fn base_schema(name: &str) -> Map<String, Value> {
    match name {
        "start_thread" => object(
            [
                (
                    "title",
                    json!({ "type": "string", "minLength": 1, "maxLength": START_THREAD_TITLE_MAX_LENGTH }),
                ),
                (
                    "description",
                    json!({ "type": "string", "minLength": 1, "maxLength": START_THREAD_DESCRIPTION_MAX_LENGTH }),
                ),
            ],
            ["title", "description"],
        ),
        "multi_tool_use_parallel" => object(
            [(
                "calls",
                json!({ "type": "array", "minItems": 1, "items": { "type": "object", "properties": { "tool": string(), "arguments": { "type": "object" } }, "required": ["tool"] } }),
            )],
            ["calls"],
        ),
        "shell" => {
            let mut schema = object(
                [
                    (
                        "command",
                        json!({
                            "type": "string",
                            "minLength": 1,
                            "maxLength": crate::shell::COMMAND_MAX_BYTES,
                        }),
                    ),
                    ("cwd", json!({ "type": "string", "minLength": 1 })),
                    (
                        "summary",
                        json!({
                            "type": "string",
                            "minLength": 1,
                            "maxLength": crate::shell::SUMMARY_MAX_CHARS,
                            "description": "Brief 2-4 word summary of what this command does, shown in the UI, e.g. \"Run unit tests\".",
                        }),
                    ),
                ],
                ["command", "summary"],
            );
            schema.insert("additionalProperties".into(), Value::Bool(false));
            schema
        }
        "edit_files" => object(
            [(
                "edits",
                json!({ "type": "array", "minItems": 1, "items": { "type": "object", "properties": { "path": string(), "find": string(), "replace": string() }, "required": ["path", "find", "replace"], "additionalProperties": false } }),
            )],
            ["edits"],
        ),
        "write_files" => object(
            [(
                "files",
                json!({ "type": "array", "minItems": 1, "items": { "type": "object", "properties": { "path": string(), "content": string() }, "required": ["path", "content"], "additionalProperties": false } }),
            )],
            ["files"],
        ),
        "delete" => object(
            [(
                "paths",
                json!({ "type": "array", "minItems": 1, "items": string() }),
            )],
            ["paths"],
        ),
        "read_files" => object(
            [(
                "files",
                json!({ "type": "array", "minItems": 1, "items": { "type": "object", "properties": { "path": string(), "start": integer_min(1), "end": integer_min(1) }, "required": ["path"], "additionalProperties": false } }),
            )],
            ["files"],
        ),
        "search_files" => search_schema("query"),
        "search_file_contents" => search_schema("regex"),
        "check_job" | "cancel_job" => object([("job", string())], ["job"]),
        "get_file_tree" => object(
            [
                ("path", string()),
                (
                    "max_depth",
                    integer_range(TREE_MAX_DEPTH_MIN, TREE_MAX_DEPTH_MAX),
                ),
                (
                    "max_results",
                    integer_range(TREE_MAX_RESULTS_MIN, TREE_MAX_RESULTS_MAX),
                ),
            ],
            ["path"],
        ),
        "use_skills" => object(
            [(
                "skills",
                json!({ "type": "array", "minItems": 1, "items": { "type": "object", "properties": { "skill": string(), "include_resources": { "type": "boolean" } }, "required": ["skill"], "additionalProperties": false } }),
            )],
            ["skills"],
        ),
        "read_skill_resources" => object(
            [(
                "resources",
                json!({ "type": "array", "minItems": 1, "items": { "type": "object", "properties": { "skill": string(), "resource_path": string() }, "required": ["skill", "resource_path"], "additionalProperties": false } }),
            )],
            ["resources"],
        ),
        "web_search" => object(
            [
                (
                    "query",
                    json!({ "type": "string", "minLength": 1, "maxLength": WEB_QUERY_MAX_LEN, "description": format!("At most {WEB_QUERY_MAX_WORDS} whitespace-delimited words.") }),
                ),
                (
                    "region",
                    json!({ "type": "string", "pattern": "^[a-zA-Z]{2}-[a-zA-Z]{2}$", "description": "Optional country and search-language code, such as us-en or uk-en." }),
                ),
                (
                    "safe_search",
                    json!({ "type": "string", "enum": ["on", "moderate", "off"], "description": "Content filtering preference; defaults to moderate." }),
                ),
                (
                    "max_results",
                    integer_range(WEB_SEARCH_MAX_RESULTS_MIN, WEB_SEARCH_MAX_RESULTS_MAX),
                ),
                ("max_bytes", web_output_bytes_schema()),
            ],
            ["query"],
        ),
        "web_search_images" => object(
            [
                (
                    "query",
                    json!({ "type": "string", "minLength": 1, "maxLength": WEB_IMAGES_QUERY_MAX_LEN, "description": format!("At most {WEB_IMAGES_QUERY_MAX_WORDS} whitespace-delimited words.") }),
                ),
                (
                    "max_results",
                    integer_range(WEB_SEARCH_MAX_RESULTS_MIN, WEB_IMAGES_MAX_RESULTS_MAX),
                ),
                ("max_bytes", web_output_bytes_schema()),
            ],
            ["query"],
        ),
        "fetch_page" => object(
            [
                ("url", json!({ "type": "string", "minLength": 1 })),
                ("max_bytes", web_output_bytes_schema()),
            ],
            ["url"],
        ),
        "list_routine_events" => object([], []),
        "create_routine" => object(
            [
                ("name", json!({ "type": "string", "minLength": 1 })),
                (
                    "instruction",
                    json!({ "type": "string", "minLength": 1, "description": "Self-contained instruction for each run (the only context a run receives)." }),
                ),
                (
                    "conversation",
                    json!({ "type": "string", "enum": ["ongoing", "separate"], "description": "Required, no default, fixed at creation. Use `ongoing` for recurring summaries/digests or when later runs need earlier runs' context (e.g. summarising what changed since yesterday); use `separate` when each occasion or event subject gets its own conversation (e.g. each PR review or CI failure)." }),
                ),
                (
                    "read_only",
                    json!({ "type": "boolean", "description": "Required, no default, fixed at creation. When true, runs refuse write Plugin Actions and file-editing tools." }),
                ),
                (
                    "triggers",
                    json!({ "type": "array", "minItems": 1, "items": routine_trigger_schema() }),
                ),
                (
                    "model",
                    json!({ "type": "object", "properties": { "profileId": string(), "modelId": string() }, "required": ["profileId", "modelId"], "description": "Optional model override. Defaults to the current conversation's model, then the default model." }),
                ),
            ],
            [
                "name",
                "instruction",
                "conversation",
                "read_only",
                "triggers",
            ],
        ),
        "update_routine" => object(
            [
                (
                    "routine_id",
                    json!({ "type": "string", "description": "Routine id from `get_routines`, or `\"current\"` inside any turn of a routine conversation." }),
                ),
                ("name", json!({ "type": "string", "minLength": 1 })),
                ("instruction", json!({ "type": "string", "minLength": 1 })),
                (
                    "model",
                    json!({ "type": "object", "properties": { "profileId": string(), "modelId": string() }, "required": ["profileId", "modelId"] }),
                ),
                (
                    "add_triggers",
                    json!({ "type": "array", "items": routine_trigger_schema() }),
                ),
                (
                    "remove_trigger_ids",
                    json!({ "type": "array", "items": string(), "description": "Trigger ids to remove (pair with `add_triggers` to replace a trigger atomically)." }),
                ),
                (
                    "action",
                    json!({ "type": "string", "enum": ["pause", "resume", "archive", "unarchive", "run_now"] }),
                ),
            ],
            [],
        ),
        "get_routines" => object(
            [
                (
                    "routine_id",
                    json!({ "type": "string", "description": "Inspect one routine in full (instruction, triggers, recent runs), or `\"current\"` inside a routine conversation. Omit to list routines." }),
                ),
                (
                    "state",
                    json!({ "type": "string", "enum": ["active", "archived", "all"] }),
                ),
                ("query", string()),
                ("limit", integer_range(1, 100)),
            ],
            [],
        ),
        _ => object([], []),
    }
}

fn routine_trigger_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": ["at", "recurring", "event", "app_launch"] },
            "timezone": { "type": "string", "description": "Optional IANA timezone (defaults to the device timezone)." },
            "spec": {
                "type": "object",
                "description": "Omit for `app_launch`. `at`: `{ date?, time }` (HH:MM; omitted date picks next occurrence) or `{ inMinutes }`. `recurring`: `{ frequency: daily|weekly|monthly, time, interval?, date?, weekdays?: [MO..SU], monthDay?, ending?: never|on_date|after_count, endDate?, endCount? }`. `event`: `{ pluginId, eventType, pollIntervalSeconds?, filters?: [{ field, operator, values }] }`."
            }
        },
        "required": ["kind"]
    })
}

fn search_schema(query: &'static str) -> Map<String, Value> {
    object(
        [
            (query, string()),
            (
                "max_results",
                integer_range(SEARCH_MAX_RESULTS_MIN, SEARCH_MAX_RESULTS_MAX),
            ),
            ("in", string()),
        ],
        [query],
    )
}

fn object<const P: usize, const R: usize>(
    properties: [(&str, Value); P],
    required: [&str; R],
) -> Map<String, Value> {
    Map::from_iter([
        ("type".into(), "object".into()),
        (
            "properties".into(),
            Value::Object(
                properties
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value))
                    .collect(),
            ),
        ),
        (
            "required".into(),
            Value::Array(required.into_iter().map(Value::from).collect()),
        ),
    ])
}

fn string() -> Value {
    json!({ "type": "string" })
}

fn integer_min(minimum: usize) -> Value {
    json!({ "type": "integer", "minimum": minimum })
}

fn integer_range(minimum: usize, maximum: usize) -> Value {
    json!({ "type": "integer", "minimum": minimum, "maximum": maximum })
}

fn web_output_bytes_schema() -> Value {
    json!({
        "type": "integer",
        "minimum": WEB_OUTPUT_BYTES_MIN,
        "maximum": WEB_OUTPUT_BYTES_MAX,
        "description": "Maximum output bytes (64-524288; default 65536).",
    })
}
