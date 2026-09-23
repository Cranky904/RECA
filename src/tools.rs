use crate::{
    app::{
        Attachment, AttachmentKind, ComputerAccess, FilesystemAccess, ImageModelCapabilities,
        MediaGenerationMetadata, MemoryAccess, SearchBackend, SearchConfig, Usage, WorkFileChange,
    },
    memory, recall,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use chrono::{Local, Utc};
use chrono_tz::Tz;
use globset::Glob;
use image::GenericImageView;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::IpAddr,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;
use walkdir::WalkDir;

const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_RESULTS: usize = 100;
const MAX_WEB_BYTES: u64 = 1024 * 1024;
const MAX_WEB_CHARS: usize = 30_000;
const MAX_IMAGE_INPUT_BYTES: u64 = 20 * 1024 * 1024;
const MAX_IMAGE_INPUT_PIXELS: u64 = 8192 * 8192;
const MODEL_IMAGE_INPUT_KEY: &str = "_reca_image_input";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelImageInput {
    pub data_url: String,
}

pub fn take_model_image_input(output: &mut Value) -> Option<ModelImageInput> {
    let value = output.as_object_mut()?.remove(MODEL_IMAGE_INPUT_KEY)?;
    Some(ModelImageInput {
        data_url: value["data_url"].as_str()?.to_owned(),
    })
}

pub struct ToolContext {
    pub workspace_roots: Vec<PathBuf>,
    pub filesystem_access: FilesystemAccess,
    pub computer_access: ComputerAccess,
    pub memory_access: MemoryAccess,
    pub source_chat_id: String,
    pub preset_id: Option<String>,
    pub max_recall_results: usize,
    pub work_mode: bool,
    pub web_cache_ttl_secs: u64,
    pub search_config: SearchConfig,
    pub image_api_key: Option<String>,
    pub image_model: String,
    pub image_capabilities: Option<ImageModelCapabilities>,
    pub computer_session:
        Option<std::sync::Arc<std::sync::Mutex<crate::computer::ComputerSession>>>,
}

fn image_parameter_values(capabilities: &ImageModelCapabilities, name: &str) -> Vec<String> {
    capabilities
        .supported_parameters
        .get(name)
        .and_then(|descriptor| descriptor["values"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn image_parameter_supported(capabilities: &ImageModelCapabilities, name: &str) -> bool {
    capabilities.supported_parameters.contains_key(name)
}

fn image_tool_definition(
    filesystem_access: FilesystemAccess,
    work_mode: bool,
    image_model: &str,
    capabilities: Option<&ImageModelCapabilities>,
) -> Option<Value> {
    if image_model.trim().is_empty() {
        return None;
    }
    let capabilities = capabilities?;
    if work_mode
        && !matches!(
            filesystem_access,
            FilesystemAccess::Medium | FilesystemAccess::High
        )
    {
        return None;
    }
    if work_mode {
        return Some(json!({"type":"function","function":{
            "name":"generate_image",
            "description":format!("Generate or edit an image with the configured OpenRouter image model ({image_model}), validate the decoded result, optionally resize to exact dimensions, and write it inside the active Work workspace. The output write uses RECA's filesystem permission flow. Use reference_images only for paths already inside the workspace."),
            "parameters":{"type":"object","properties":{
                "prompt":{"type":"string","minLength":1,"description":"A precise description of the image to generate or the edit to apply."},
                "output_path":{"type":"string","minLength":1,"description":"Output path inside the active Work workspace. Relative paths resolve from its root."},
                "width":{"type":"integer","minimum":1,"maximum":8192,"description":"Requested output width in pixels. Provide with height."},
                "height":{"type":"integer","minimum":1,"maximum":8192,"description":"Requested output height in pixels. Provide with width."},
                "format":{"type":"string","enum":["png","jpeg","webp"],"description":"Final validated file format. Defaults from output_path, then PNG."},
                "transparency":{"type":"boolean","default":false,"description":"Request a transparent background. Requires PNG or WebP and provider support."},
                "exact_dimensions":{"type":"boolean","default":false,"description":"Guarantee width and height exactly. If the provider cannot generate them directly, RECA resizes the decoded image."},
                "pixel_art":{"type":"boolean","default":false,"description":"Treat the result as pixel art; exact-dimension resizing uses nearest-neighbor sampling."},
                "reference_images":{"type":"array","maxItems":16,"items":{"type":"string"},"description":"Optional image paths inside the workspace used as generation references; availability depends on the configured model."}
            },"required":["prompt","output_path"],"additionalProperties":false}
        }}));
    }

    let requested_ratios = ["1:1", "4:3", "16:9"];
    let supported_ratios = image_parameter_values(capabilities, "aspect_ratio");
    let ratios = requested_ratios
        .into_iter()
        .filter(|ratio| {
            supported_ratios.iter().any(|value| value == ratio)
                || (supported_ratios.is_empty()
                    && image_parameter_supported(capabilities, "aspect_ratio"))
        })
        .collect::<Vec<_>>();
    let mut properties = json!({
        "prompt":{"type":"string","minLength":1,"description":"A precise description of the image to generate."}
    });
    if !ratios.is_empty() {
        properties["aspect_ratio"] = json!({
            "type":"string",
            "enum":ratios,
            "description":"Aspect ratio supported by the configured image model. Omit to use its default."
        });
    }
    let mut sizes = image_parameter_values(capabilities, "size");
    if sizes.is_empty() {
        sizes = image_parameter_values(capabilities, "resolution");
    }
    if !sizes.is_empty() {
        properties["size"] = json!({
            "type":"string",
            "enum":sizes,
            "description":"Provider-supported image size or resolution tier. Omit to use the provider default."
        });
    }
    Some(json!({"type":"function","function":{
        "name":"generate_image",
        "description":format!("Generate one PNG conversation attachment with the configured OpenRouter image model ({image_model}). RECA validates and converts the returned image to PNG. Custom dimensions, output formats, and filesystem paths are unavailable in Chat mode."),
        "parameters":{"type":"object","properties":properties,"required":["prompt"],"additionalProperties":false}
    }}))
}

fn music_tool_definition(filesystem_access: FilesystemAccess, work_mode: bool) -> Value {
    let timed_note = json!({
        "type":"object",
        "properties":{
            "pitch":{"type":"integer","minimum":0,"maximum":127,"description":"MIDI note number; middle C is 60."},
            "start_beat":{"type":"number","minimum":0,"maximum":10000},
            "duration_beats":{"type":"number","exclusiveMinimum":0,"maximum":10000},
            "velocity":{"type":"integer","minimum":1,"maximum":127,"default":96}
        },
        "required":["pitch","start_beat","duration_beats"],
        "additionalProperties":false
    });
    let chord = json!({
        "type":"object",
        "properties":{
            "pitches":{"type":"array","items":{"type":"integer","minimum":0,"maximum":127},"minItems":2,"maxItems":16,"description":"MIDI note numbers sounded together."},
            "start_beat":{"type":"number","minimum":0,"maximum":10000},
            "duration_beats":{"type":"number","exclusiveMinimum":0,"maximum":10000},
            "velocity":{"type":"integer","minimum":1,"maximum":127,"default":88}
        },
        "required":["pitches","start_beat","duration_beats"],
        "additionalProperties":false
    });
    let mut properties = json!({
        "tempo_bpm":{"type":"number","minimum":20,"maximum":400,"description":"Initial tempo in beats per minute."},
        "time_signature":{"type":"object","properties":{"numerator":{"type":"integer","minimum":1,"maximum":32},"denominator":{"type":"integer","enum":[1,2,4,8,16,32]}},"required":["numerator","denominator"],"additionalProperties":false},
        "tempo_changes":{"type":"array","maxItems":128,"items":{"type":"object","properties":{"beat":{"type":"number","minimum":0,"maximum":10000},"bpm":{"type":"number","minimum":20,"maximum":400}},"required":["beat","bpm"],"additionalProperties":false}},
        "tracks":{"type":"array","maxItems":15,"description":"Melodic General MIDI instrument tracks.","items":{
            "type":"object",
            "properties":{
                "name":{"type":"string","maxLength":80},
                "instrument":{"type":"integer","minimum":0,"maximum":127,"description":"Zero-based General MIDI program number: 0 piano, 24 nylon guitar, 32 bass, 40 violin, 48 strings, 56 trumpet, 73 flute, 80 square lead, etc."},
                "channel":{"type":"integer","minimum":1,"maximum":16,"description":"Optional one-based MIDI channel. Channel 10 is reserved for drums."},
                "volume":{"type":"integer","minimum":0,"maximum":127,"default":100},
                "pan":{"type":"integer","minimum":0,"maximum":127,"default":64},
                "notes":{"type":"array","maxItems":10000,"items":timed_note},
                "chords":{"type":"array","maxItems":2000,"items":chord}
            },
            "required":["instrument"],
            "additionalProperties":false
        }},
        "drums":{"type":"array","maxItems":10000,"description":"General MIDI percussion events on channel 10. Common pitches: 36 kick, 38 snare, 42 closed hi-hat, 46 open hi-hat, 49 crash.","items":{
            "type":"object",
            "properties":{
                "pitch":{"type":"integer","minimum":0,"maximum":127},
                "start_beat":{"type":"number","minimum":0,"maximum":10000},
                "duration_beats":{"type":"number","exclusiveMinimum":0,"maximum":10000,"default":0.125},
                "velocity":{"type":"integer","minimum":1,"maximum":127,"default":100}
            },
            "required":["pitch","start_beat"],
            "additionalProperties":false
        }},
        "output_filename":{"type":"string","description":"Audio attachment filename. Supported exports: .wav, .mp3, .ogg, .opus, .flac, .m4a, .aac, .webm, .aiff, or .aif. Chat mode stores it in RECA's managed attachment storage."},
        "gain":{"type":"number","minimum":0.0,"maximum":10.0,"default":0.8,"description":"FluidSynth master gain."},
        "timeout_seconds":{"type":"integer","minimum":1,"maximum":600,"default":120}
    });
    if work_mode
        && matches!(
            filesystem_access,
            FilesystemAccess::Medium | FilesystemAccess::High
        )
    {
        properties["output_path"] = json!({
            "type":"string",
            "description":"Optional audio output path inside the active Work workspace. Relative paths resolve from the workspace root and use the existing filesystem permission/confirmation flow."
        });
    }
    json!({"type":"function","function":{
        "name":"generate_music",
        "description":"Compose validated Standard MIDI from structured notes, chords, tempo changes, General MIDI instruments, drums, velocities, and beat timing; render it to audio with FluidSynth; then use FFmpeg only when final format conversion is required. You may call this repeatedly for multiple compositions. Success is returned only after every required stage succeeds and the audio file exists.",
        "parameters":{"type":"object","properties":properties,"required":["tempo_bpm"],"additionalProperties":false}
    }})
}

#[cfg(test)]
pub fn definitions(
    memory_access: MemoryAccess,
    filesystem_access: FilesystemAccess,
    web_search_enabled: bool,
    needs_title: bool,
    work_mode: bool,
) -> Value {
    definitions_with_image(
        memory_access,
        filesystem_access,
        web_search_enabled,
        needs_title,
        work_mode,
        "",
        None,
        true,
        ComputerAccess::None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn definitions_with_image(
    memory_access: MemoryAccess,
    filesystem_access: FilesystemAccess,
    web_search_enabled: bool,
    needs_title: bool,
    work_mode: bool,
    image_model: &str,
    image_capabilities: Option<&ImageModelCapabilities>,
    model_supports_images: bool,
    computer_access: ComputerAccess,
) -> Value {
    let filesystem_access = if work_mode {
        filesystem_access
    } else {
        FilesystemAccess::None
    };
    let mut tools = json!([
     {"type":"function","function":{"name":"get_time","description":"Get the current local and UTC time, optionally in an IANA timezone.","parameters":{"type":"object","properties":{"timezone":{"type":"string","description":"IANA timezone such as Europe/Budapest"}}}}}
    ]).as_array().unwrap().clone();
    tools.push(music_tool_definition(filesystem_access, work_mode));
    if let Some(tool) = image_tool_definition(
        filesystem_access,
        work_mode,
        image_model,
        image_capabilities,
    ) {
        tools.push(tool);
    }
    if !work_mode {
        tools.extend([
            json!({"type":"function","function":{
                "name":"browse_directories",
                "description":"List only immediate child directories at an absolute path. This Chat-mode navigation tool can start at / and reveal directory names, but never lists or reads files. Use it to identify the workspace directory before proposing Work mode.",
                "parameters":{"type":"object","properties":{"path":{"type":"string","description":"Absolute directory path to inspect; use / to start at the filesystem root."}},"required":["path"],"additionalProperties":false}
            }}),
            json!({"type":"function","function":{
                "name":"propose_work_mode",
                "description":"Show an interactive option that lets the user switch this conversation to Work mode at a specific workspace directory. Use this when the request requires workspace files, shell commands, or other Work-only capabilities. Briefly explain why switching would help in your normal response before calling this tool. The chosen directory may not exist yet; RECA creates it only if the user clicks Switch. This proposes the switch and never changes modes by itself.",
                "parameters":{"type":"object","properties":{"path":{"type":"string","description":"Absolute directory to use as the Work workspace. Choose the directory you inspected or intend to create."}},"required":["path"],"additionalProperties":false}
            }})
        ]);
    }
    if memory_access != MemoryAccess::None {
        tools.extend([
            json!({"type":"function","function":{"name":"conversation_search","description":"Search normalized conversation titles and keywords locally using partial lexical matching. Returns compact ranked metadata and cached or lazily generated summaries, never complete conversations.","parameters":{"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":25}},"required":["query"]}}}),
            json!({"type":"function","function":{"name":"conversation_overview","description":"Read one cached conversation overview and its bounded chunk metadata after conversation_search.","parameters":{"type":"object","properties":{"conversation_id":{"type":"string"}},"required":["conversation_id"]}}}),
            json!({"type":"function","function":{"name":"conversation_search_messages","description":"Search original messages within one conversation when its summaries lack needed detail. Returns bounded excerpts and message IDs.","parameters":{"type":"object","properties":{"conversation_id":{"type":"string"},"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":25}},"required":["conversation_id","query"]}}}),
            json!({"type":"function","function":{"name":"conversation_read_range","description":"Read a bounded original-message range using IDs obtained from recall results. Use only when source context is necessary.","parameters":{"type":"object","properties":{"conversation_id":{"type":"string"},"start_message_id":{"type":"string"},"end_message_id":{"type":"string"}},"required":["conversation_id","start_message_id","end_message_id"]}}}),
        ]);
    }
    if filesystem_access != FilesystemAccess::None {
        tools.extend([
            json!({"type":"function","function":{"name":"read_file","description":"Read a UTF-8 text file inside an allowed workspace root. This tool cannot modify files.","parameters":{"type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"line_count":{"type":"integer","minimum":1,"maximum":1000}},"required":["path"]}}}),
            json!({"type":"function","function":{"name":"list_directory","description":"List files and directories inside an allowed workspace root.","parameters":{"type":"object","properties":{"path":{"type":"string","default":"."},"depth":{"type":"integer","minimum":1,"maximum":5}}}}}),
            json!({"type":"function","function":{"name":"find_files","description":"Find likely files by path or filename before searching contents. Accepts space-separated terms and returns ranked matching paths across the workspace.","parameters":{"type":"object","properties":{"query":{"type":"string"},"path":{"type":"string","default":"."},"max_results":{"type":"integer","minimum":1,"maximum":100}},"required":["query"]}}}),
            json!({"type":"function","function":{"name":"search_files","description":"Search UTF-8 files in allowed workspace roots for literal text.","parameters":{"type":"object","properties":{"query":{"type":"string"},"path":{"type":"string","default":"."},"glob":{"type":"string","description":"Optional glob such as **/*.md"},"max_results":{"type":"integer","minimum":1,"maximum":100}},"required":["query"]}}}),
        ]);
        if work_mode && model_supports_images {
            tools.push(json!({"type":"function","function":{
                "name":"view_image",
                "description":"Read and inspect a PNG, JPEG, or WebP image inside the active Work workspace. Returns validated path, format, dimensions, and file size, and supplies the decoded image as a real multimodal model input.",
                "parameters":{"type":"object","properties":{"path":{"type":"string","minLength":1,"description":"Image path inside the active Work workspace. Relative paths resolve from its root."}},"required":["path"],"additionalProperties":false}
            }}));
        }
    }
    if matches!(
        filesystem_access,
        FilesystemAccess::Medium | FilesystemAccess::High
    ) {
        tools.extend([
            json!({"type":"function","function":{"name":"create_file","description":"Create a new UTF-8 text file inside an allowed workspace root. Fails if it already exists.","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}}}),
            json!({"type":"function","function":{"name":"write_file","description":"Write complete UTF-8 text content to a file inside an allowed workspace root, creating or replacing it.","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}}}),
            json!({"type":"function","function":{"name":"edit_file","description":"Replace one exact text occurrence in a UTF-8 file inside an allowed workspace root.","parameters":{"type":"object","properties":{"path":{"type":"string"},"old_text":{"type":"string"},"new_text":{"type":"string"}},"required":["path","old_text","new_text"]}}}),
            json!({"type":"function","function":{"name":"create_directory","description":"Create a directory and any missing parents inside an allowed workspace root.","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}}),
        ]);
    }
    if web_search_enabled {
        tools.extend([
        json!({"type":"function","function":{"name":"web_search","description":"Search the public web for current information. Returns titles, URLs, and short snippets; use fetch_url to inspect a result.","parameters":{"type":"object","properties":{"query":{"type":"string"},"max_results":{"type":"integer","minimum":1,"maximum":10}},"required":["query"]}}}),
        json!({"type":"function","function":{"name":"fetch_url","description":"Fetch a public HTTP or HTTPS page and return readable text. Use this after web_search when the page contents are needed.","parameters":{"type":"object","properties":{"url":{"type":"string"}},"required":["url"]}}})]);
    }
    if needs_title {
        tools.push(json!({"type":"function","function":{"name":"set_conversation_title","description":"Set a concise descriptive title and 5–15 useful lexical retrieval keywords for this new conversation. Call exactly once during the first response.","parameters":{"type":"object","properties":{"title":{"type":"string","minLength":2,"maxLength":48},"keywords":{"type":"array","items":{"type":"string"},"minItems":5,"maxItems":15}},"required":["title","keywords"]}}}));
    }
    if memory_access != MemoryAccess::None {
        let description = if memory_access == MemoryAccess::Low {
            "Search persistent memories belonging only to this conversation's preset, and only when the user explicitly asks you to recall something."
        } else {
            "Proactively search memories belonging only to this conversation's preset whenever prior preferences, facts, people, or project context may help."
        };
        tools.push(json!({"type":"function","function":{"name":"memory_search","description":description,"parameters":{"type":"object","properties":{"query":{"type":"string"},"scope":{"type":"string","enum":["all","global","project","conversation"]},"type":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":50}},"required":["query"]}}}));
        tools.push(json!({"type":"function","function":{"name":"memory_inspect","description":"Inspect one memory, including lifecycle state and source conversation/message IDs. Use those IDs with conversation Recall when the distilled memory lacks exact historical detail.","parameters":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}}}));
    }
    if matches!(memory_access, MemoryAccess::Medium | MemoryAccess::High) {
        tools.extend([
            json!({"type":"function","function":{"name":"memory_add","description":"Explicitly remember a durable, useful fact with provenance to this conversation.","parameters":{"type":"object","properties":{"content":{"type":"string"},"scope":{"type":"string","enum":["global","project","conversation"]},"type":{"type":"string","enum":["preference","fact","project_fact","decision","procedure","event","relationship","temporary_context"]},"confidence":{"type":"number","minimum":0,"maximum":1},"importance":{"type":"integer","minimum":1,"maximum":10},"keywords":{"type":"array","items":{"type":"string"}},"entities":{"type":"array","items":{"type":"string"}},"source_message_ids":{"type":"array","items":{"type":"string"}}},"required":["content","scope","type","importance"]}}}),
            json!({"type":"function","function":{"name":"memory_update","description":"Correct a memory by creating a current replacement and superseding the old record while retaining provenance.","parameters":{"type":"object","properties":{"id":{"type":"string"},"content":{"type":"string"},"scope":{"type":"string","enum":["global","project","conversation"]},"type":{"type":"string"},"confidence":{"type":"number","minimum":0,"maximum":1},"importance":{"type":"integer","minimum":1,"maximum":10},"keywords":{"type":"array","items":{"type":"string"}},"source_message_ids":{"type":"array","items":{"type":"string"}}},"required":["id"]}}}),
            json!({"type":"function","function":{"name":"memory_forget","description":"Forget/reject a memory. Keeps an inactive historical record and tombstone so stale conversations cannot recreate it.","parameters":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}}}),
        ]);
    }
    if work_mode {
        tools.push(json!({"type":"function","function":{"name":"run_command","description":"Run a shell command inside the active Work workspace. Execution requires user approval and returns bounded stdout, stderr, exit code, cwd, and timeout status.","parameters":{"type":"object","properties":{"command":{"type":"string"},"cwd":{"type":"string","description":"Working directory inside the workspace; defaults to the workspace root."},"timeout":{"type":"integer","minimum":1,"maximum":600,"description":"Timeout in seconds; defaults to 120."}},"required":["command"]}}}));
        tools.extend([
            json!({"type":"function","function":{"name":"task_create","description":"Add a task to this Work conversation's temporary checklist.","parameters":{"type":"object","properties":{"title":{"type":"string"},"details":{"type":"string"}},"required":["title"]}}}),
            json!({"type":"function","function":{"name":"task_update","description":"Update a checklist task's status and optional note.","parameters":{"type":"object","properties":{"id":{"type":"string"},"status":{"type":"string","enum":["pending","active","completed","blocked"]},"note":{"type":"string"}},"required":["id","status"]}}}),
            json!({"type":"function","function":{"name":"task_remove","description":"Remove a task from this Work conversation's checklist.","parameters":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}}}),
            json!({"type":"function","function":{"name":"task_list","description":"List the current Work conversation checklist.","parameters":{"type":"object","properties":{}}}}),
        ]);
        add_computer_tools(&mut tools, computer_access, model_supports_images);
    }
    Value::Array(tools)
}

fn add_computer_tools(
    tools: &mut Vec<Value>,
    computer_access: ComputerAccess,
    model_supports_images: bool,
) {
    if computer_access == ComputerAccess::None {
        return;
    }
    tools.push(json!({"type":"function","function":{
        "name":"computer_list_windows",
        "description":"List Hyprland windows and monitors using compositor-native metadata. Returns stable window addresses, geometry, process IDs, workspaces, focus/fullscreen state, and whether each window belongs to a process launched by this RECA Work session. Never infer a target from focus alone.",
        "parameters":{"type":"object","properties":{},"additionalProperties":false}
    }}));
    if model_supports_images {
        tools.extend([
            json!({"type":"function","function":{
                "name":"computer_screenshot",
                "description":"Capture one explicitly targeted Hyprland window or monitor and supply the validated PNG as a real image input. Provide exactly one of window_id or output; never rely on the currently focused window.",
                "parameters":{"type":"object","properties":{"window_id":{"type":"string","description":"Hyprland window address returned by computer_list_windows."},"output":{"type":"string","description":"Monitor/output name returned by computer_list_windows."}},"additionalProperties":false}
            }}),
            json!({"type":"function","function":{
                "name":"computer_wait",
                "description":"Wait for UI state to settle, then capture one explicitly targeted window or monitor and return the resulting frame as a real image input.",
                "parameters":{"type":"object","properties":{"milliseconds":{"type":"integer","minimum":0,"maximum":30000,"default":1000},"window_id":{"type":"string"},"output":{"type":"string"}},"additionalProperties":false}
            }})
        ]);
    }
    if computer_access != ComputerAccess::Interact {
        return;
    }
    tools.extend([
        json!({"type":"function","function":{
            "name":"computer_launch",
            "description":"Launch a GUI command in the Work workspace, retain its process identity, wait for its Hyprland window, then focus and fullscreen that exact window before returning. Command execution uses RECA's existing confirmation flow.",
            "parameters":{"type":"object","properties":{"command":{"type":"string","minLength":1},"cwd":{"type":"string","description":"Directory inside the Work workspace; defaults to its root."},"timeout":{"type":"integer","minimum":1,"maximum":30,"default":15},"expected_class":{"type":"string","description":"Optional case-insensitive class substring used to disambiguate the launched window."},"expected_title":{"type":"string","description":"Optional case-insensitive title substring used to disambiguate the launched window."}},"required":["command"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"computer_focus_window",
            "description":"Focus one explicit Hyprland window address and verify that exact window received focus.",
            "parameters":{"type":"object","properties":{"window_id":{"type":"string"}},"required":["window_id"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"computer_set_fullscreen",
            "description":"Set fullscreen state for one explicit Hyprland window. RECA focuses and verifies the target before changing its state.",
            "parameters":{"type":"object","properties":{"window_id":{"type":"string"},"fullscreen":{"type":"boolean"}},"required":["window_id","fullscreen"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"computer_pointer",
            "description":"Move, click, hold/release a mouse button, or scroll within one explicit window. Coordinates are relative to that window and bounds-checked. Scroll requires ydotool/ydotoold.",
            "parameters":{"type":"object","properties":{"window_id":{"type":"string"},"action":{"type":"string","enum":["move","click","down","up","scroll"]},"x":{"type":"integer","minimum":0},"y":{"type":"integer","minimum":0},"button":{"type":"string","enum":["left","right","middle"],"default":"left"},"horizontal":{"type":"integer","minimum":-100,"maximum":100,"default":0},"vertical":{"type":"integer","minimum":-100,"maximum":100,"default":0}},"required":["window_id","action"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"computer_type",
            "description":"Type text into one explicit window after focusing and verifying it. Uses wtype or ydotool when available, with a Hyprland-native ASCII fallback.",
            "parameters":{"type":"object","properties":{"window_id":{"type":"string"},"text":{"type":"string","minLength":1,"maxLength":10000}},"required":["window_id","text"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"computer_keys",
            "description":"Press, hold, or release up to 16 simultaneous keys in one explicit window. Held keys are tracked and always released on cancellation or error.",
            "parameters":{"type":"object","properties":{"window_id":{"type":"string"},"keys":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"string"}},"action":{"type":"string","enum":["press","down","up"],"default":"press"}},"required":["window_id","keys"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"computer_close_window",
            "description":"Close one explicitly targeted window only when it belongs to a process launched by this RECA Work session.",
            "parameters":{"type":"object","properties":{"window_id":{"type":"string"}},"required":["window_id"],"additionalProperties":false}
        }})
    ]);
}

pub fn is_memory_write(name: &str) -> bool {
    matches!(
        name,
        "memory_add" | "memory_update" | "memory_forget" | "memory_delete"
    )
}
pub fn is_filesystem_write(name: &str) -> bool {
    matches!(
        name,
        "create_file" | "edit_file" | "write_file" | "create_directory"
    )
}
pub fn is_filesystem_write_call(name: &str, arguments: &str) -> bool {
    is_filesystem_write(name)
        || name == "generate_image"
        || (name == "generate_music"
            && serde_json::from_str::<Value>(arguments)
                .ok()
                .and_then(|args| args["output_path"].as_str().map(str::to_owned))
                .is_some_and(|path| !path.trim().is_empty()))
}
pub fn is_task_tool(name: &str) -> bool {
    matches!(
        name,
        "task_create" | "task_update" | "task_remove" | "task_list"
    )
}
pub fn is_media_generation_tool(name: &str) -> bool {
    matches!(
        name,
        "generate_music" | "generate_audio" | "generate_image" | "generate_video"
    )
}
pub fn is_computer_tool(name: &str) -> bool {
    name.starts_with("computer_")
}
pub fn is_command_tool(name: &str) -> bool {
    matches!(name, "run_command" | "computer_launch")
}
pub fn execute(name: &str, arguments: &str, context: &ToolContext) -> Result<Value, String> {
    let args: Value = match serde_json::from_str(arguments) {
        Ok(args) => args,
        Err(error) => {
            if is_computer_tool(name) {
                release_computer_inputs(context);
            }
            return Err(format!("Invalid arguments: {error}"));
        }
    };
    if is_computer_tool(name) {
        if !context.work_mode {
            return Err("Computer tools are available only in Work mode".into());
        }
        if context.computer_access == ComputerAccess::None {
            return Err("Computer Access permission is None".into());
        }
        if !matches!(
            name,
            "computer_list_windows" | "computer_screenshot" | "computer_wait"
        ) && context.computer_access != ComputerAccess::Interact
        {
            return Err(format!(
                "{name} requires Computer Access: Interact; the current permission is View"
            ));
        }
    }
    let result = match name {
        "generate_music" => generate_music(&args, context),
        "generate_image"
            if !context.work_mode
                || matches!(
                    context.filesystem_access,
                    FilesystemAccess::Medium | FilesystemAccess::High
                ) =>
        {
            generate_image(&args, context)
        }
        "browse_directories" if !context.work_mode => browse_directories(&args),
        "read_file" if context.work_mode && context.filesystem_access != FilesystemAccess::None => {
            read_file(&args, context)
        }
        "view_image"
            if context.work_mode && context.filesystem_access != FilesystemAccess::None =>
        {
            view_image(&args, context)
        }
        "find_files"
            if context.work_mode && context.filesystem_access != FilesystemAccess::None =>
        {
            find_files(&args, context)
        }
        "list_directory"
            if context.work_mode && context.filesystem_access != FilesystemAccess::None =>
        {
            list_directory(&args, context)
        }
        "search_files"
            if context.work_mode && context.filesystem_access != FilesystemAccess::None =>
        {
            search_files(&args, context)
        }
        "create_file"
            if context.work_mode
                && matches!(
                    context.filesystem_access,
                    FilesystemAccess::Medium | FilesystemAccess::High
                ) =>
        {
            create_file(&args, context)
        }
        "write_file"
            if context.work_mode
                && matches!(
                    context.filesystem_access,
                    FilesystemAccess::Medium | FilesystemAccess::High
                ) =>
        {
            write_file(&args, context)
        }
        "edit_file"
            if context.work_mode
                && matches!(
                    context.filesystem_access,
                    FilesystemAccess::Medium | FilesystemAccess::High
                ) =>
        {
            edit_file(&args, context)
        }
        "create_directory"
            if context.work_mode
                && matches!(
                    context.filesystem_access,
                    FilesystemAccess::Medium | FilesystemAccess::High
                ) =>
        {
            create_directory(&args, context)
        }
        "get_time" => get_time(&args),
        "conversation_search" if context.memory_access != MemoryAccess::None => recall::search(
            args["query"].as_str().ok_or("query is required")?,
            args["limit"]
                .as_u64()
                .map_or(context.max_recall_results, |limit| limit as usize)
                .min(context.max_recall_results),
        )
        .map_err(|e| e.to_string()),
        "conversation_overview" if context.memory_access != MemoryAccess::None => {
            conversation_overview(&args)
        }
        "conversation_search_messages" if context.memory_access != MemoryAccess::None => {
            recall::search_messages(
                args["conversation_id"]
                    .as_str()
                    .ok_or("conversation_id is required")?,
                args["query"].as_str().ok_or("query is required")?,
                args["limit"]
                    .as_u64()
                    .map_or(context.max_recall_results, |limit| limit as usize)
                    .min(context.max_recall_results),
            )
            .map_err(|e| e.to_string())
        }
        "conversation_read_range" if context.memory_access != MemoryAccess::None => {
            recall::read_range(
                args["conversation_id"]
                    .as_str()
                    .ok_or("conversation_id is required")?,
                args["start_message_id"]
                    .as_str()
                    .ok_or("start_message_id is required")?,
                args["end_message_id"]
                    .as_str()
                    .ok_or("end_message_id is required")?,
            )
            .map_err(|e| e.to_string())
        }
        "web_search" => web_search(&args, context),
        "fetch_url" => fetch_url(&args, context),
        "set_conversation_title" => {
            let title = args["title"].as_str().ok_or("title is required")?.trim();
            if title.is_empty() {
                Err("title cannot be empty".into())
            } else {
                let keywords = args["keywords"]
                    .as_array()
                    .ok_or("keywords are required")?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let keywords = normalize_search_keywords(keywords);
                if !(5..=15).contains(&keywords.len()) {
                    return Err("5–15 unique keywords are required".into());
                }
                Ok(json!({"title":title.chars().take(48).collect::<String>(),"keywords":keywords}))
            }
        }
        "memory_search" if context.memory_access != MemoryAccess::None => {
            memory_search(&args, context)
        }
        "memory_inspect" if context.memory_access != MemoryAccess::None => {
            memory_inspect(&args, context)
        }
        "memory_add"
            if matches!(
                context.memory_access,
                MemoryAccess::Medium | MemoryAccess::High
            ) =>
        {
            memory_add(&args, context)
        }
        "memory_update"
            if matches!(
                context.memory_access,
                MemoryAccess::Medium | MemoryAccess::High
            ) =>
        {
            memory_update(&args, context)
        }
        "memory_forget" | "memory_delete"
            if matches!(
                context.memory_access,
                MemoryAccess::Medium | MemoryAccess::High
            ) =>
        {
            memory_forget(&args, context)
        }
        "computer_list_windows"
            if context.work_mode && context.computer_access != ComputerAccess::None =>
        {
            computer_list_windows(context)
        }
        "computer_screenshot"
            if context.work_mode && context.computer_access != ComputerAccess::None =>
        {
            computer_screenshot(&args, context)
        }
        "computer_wait" if context.work_mode && context.computer_access != ComputerAccess::None => {
            computer_wait(&args, context)
        }
        "computer_launch"
            if context.work_mode && context.computer_access == ComputerAccess::Interact =>
        {
            computer_launch(&args, context)
        }
        "computer_focus_window"
            if context.work_mode && context.computer_access == ComputerAccess::Interact =>
        {
            computer_focus_window(&args, context)
        }
        "computer_set_fullscreen"
            if context.work_mode && context.computer_access == ComputerAccess::Interact =>
        {
            computer_set_fullscreen(&args, context)
        }
        "computer_pointer"
            if context.work_mode && context.computer_access == ComputerAccess::Interact =>
        {
            computer_pointer(&args, context)
        }
        "computer_type"
            if context.work_mode && context.computer_access == ComputerAccess::Interact =>
        {
            computer_type(&args, context)
        }
        "computer_keys"
            if context.work_mode && context.computer_access == ComputerAccess::Interact =>
        {
            computer_keys(&args, context)
        }
        "computer_close_window"
            if context.work_mode && context.computer_access == ComputerAccess::Interact =>
        {
            computer_close_window(&args, context)
        }
        "run_command" if context.work_mode => run_command(&args, context),
        _ => Err(format!("Unknown tool: {name}")),
    };
    if is_computer_tool(name) && result.is_err() {
        release_computer_inputs(context);
    }
    result
}

fn release_computer_inputs(context: &ToolContext) {
    if let Some(session) = &context.computer_session
        && let Ok(mut session) = session.try_lock()
    {
        session.release_all();
    }
}

fn normalize_search_keywords(keywords: Vec<String>) -> Vec<String> {
    let mut keywords = keywords
        .into_iter()
        .map(|word| word.trim().to_lowercase())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    keywords.sort();
    keywords.dedup();
    keywords.truncate(15);
    keywords
}

pub fn preview_command(arguments: &str, context: &ToolContext) -> Result<(String, String), String> {
    let args: Value =
        serde_json::from_str(arguments).map_err(|e| format!("Invalid arguments: {e}"))?;
    let command = text_argument(&args, "command")?.trim().to_owned();
    if command.is_empty() {
        return Err("command cannot be empty".into());
    }
    let cwd = args["cwd"].as_str().unwrap_or(".");
    let (cwd, _) = safe_path(context, cwd, false)?;
    if !cwd.is_dir() {
        return Err("Command working directory is not a directory".into());
    }
    Ok((command, cwd.display().to_string()))
}

pub fn command_uses_privilege_escalation(arguments: &str) -> bool {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|args| args["command"].as_str().map(str::to_owned))
        .is_some_and(|command| {
            command
                .split(|c: char| c.is_whitespace() || ";|&()".contains(c))
                .any(|word| matches!(word, "sudo" | "doas" | "pkexec" | "su"))
        })
}

fn run_command(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let command = text_argument(args, "command")?.trim();
    let requested_cwd = args["cwd"].as_str().unwrap_or(".");
    let (cwd, root) = safe_path(context, requested_cwd, false)?;
    if !cwd.is_dir() {
        return Err("Command working directory is not a directory".into());
    }
    let timeout = args["timeout"].as_u64().unwrap_or(120).clamp(1, 600);
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(&cwd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start command: {e}"))?;
    let stdout = child.stdout.take().ok_or("Could not capture stdout")?;
    let stderr = child.stderr.take().ok_or("Could not capture stderr")?;
    let out_thread = std::thread::spawn(move || bounded_read(stdout));
    let err_thread = std::thread::spawn(move || bounded_read(stderr));
    let started = std::time::Instant::now();
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break (status, false);
        }
        if started.elapsed() >= Duration::from_secs(timeout) {
            let _ = child.kill();
            break (child.wait().map_err(|e| e.to_string())?, true);
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let stdout = out_thread.join().map_err(|_| "stdout capture failed")?;
    let stderr = err_thread.join().map_err(|_| "stderr capture failed")?;
    Ok(json!({
        "command": command,
        "cwd": cwd.strip_prefix(root).unwrap_or(&cwd),
        "exit_code": status.code(),
        "success": status.success() && !timed_out,
        "timed_out": timed_out,
        "stdout": stdout,
        "stderr": stderr
    }))
}

fn with_computer_session<T>(
    context: &ToolContext,
    operation: impl FnOnce(&mut crate::computer::ComputerSession) -> Result<T, String>,
) -> Result<T, String> {
    let session = context.computer_session.as_ref().ok_or(
        "Computer Access is unavailable because no supported desktop session was detected",
    )?;
    let mut session = session
        .lock()
        .map_err(|_| "Computer Access session lock was poisoned".to_owned())?;
    let mut result = operation(&mut session);
    if result.is_ok()
        && let Err(error) = session.ensure_active()
    {
        result = Err(error);
    }
    if result.is_err() {
        session.release_all();
    }
    result
}

fn computer_list_windows(context: &ToolContext) -> Result<Value, String> {
    with_computer_session(context, |session| {
        Ok(json!({
            "backend": session.backend_name(),
            "windows": session.list_windows()?,
            "monitors": session.list_monitors()?
        }))
    })
}

fn screenshot_target(args: &Value) -> Result<(&str, &str), String> {
    let window = args["window_id"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let output = args["output"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match (window, output) {
        (Some(window), None) => Ok(("window", window)),
        (None, Some(output)) => Ok(("output", output)),
        (None, None) => Err("Provide exactly one of window_id or output".into()),
        (Some(_), Some(_)) => Err("Provide window_id or output, not both".into()),
    }
}

fn capture_computer_frame(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let (target_type, target) = screenshot_target(args)?;
    let (bytes, backend) = with_computer_session(context, |session| {
        let backend = session.backend_name();
        let bytes = match target_type {
            "window" => session.capture_window(target),
            "output" => session.capture_monitor(target),
            _ => unreachable!(),
        }?;
        Ok((bytes, backend))
    })?;
    let mut result = validated_model_image(&bytes, "Computer screenshot")?;
    result["backend"] = Value::String(backend.into());
    result["target_type"] = Value::String(target_type.into());
    result[if target_type == "window" {
        "window_id"
    } else {
        "output"
    }] = Value::String(target.into());
    Ok(result)
}

fn computer_screenshot(args: &Value, context: &ToolContext) -> Result<Value, String> {
    capture_computer_frame(args, context)
}

fn computer_wait(args: &Value, context: &ToolContext) -> Result<Value, String> {
    screenshot_target(args)?;
    let milliseconds = args["milliseconds"].as_u64().unwrap_or(1_000).min(30_000);
    let cancelled = {
        let session = context.computer_session.as_ref().ok_or(
            "Computer Access is unavailable because no supported desktop session was detected",
        )?;
        session
            .lock()
            .map_err(|_| "Computer Access session lock was poisoned".to_owned())?
            .cancellation_flag()
    };
    let started = std::time::Instant::now();
    let duration = Duration::from_millis(milliseconds);
    while started.elapsed() < duration {
        if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("Computer control was cancelled by the user".into());
        }
        std::thread::sleep(
            Duration::from_millis(25).min(duration.saturating_sub(started.elapsed())),
        );
    }
    let mut result = capture_computer_frame(args, context)?;
    result["waited_ms"] = json!(milliseconds);
    Ok(result)
}

fn computer_launch(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let command = text_argument(args, "command")?.trim();
    let requested_cwd = args["cwd"].as_str().unwrap_or(".");
    let (cwd, _) = safe_path(context, requested_cwd, false)?;
    if !cwd.is_dir() {
        return Err("GUI command working directory is not a directory".into());
    }
    let timeout = Duration::from_secs(args["timeout"].as_u64().unwrap_or(15).clamp(1, 30));
    let expected_class = args["expected_class"].as_str();
    let expected_title = args["expected_title"].as_str();
    with_computer_session(context, |session| {
        let (launch_id, window) =
            session.launch(command, &cwd, timeout, expected_class, expected_title)?;
        Ok(json!({
            "success": true,
            "launch_id": launch_id,
            "command": command,
            "cwd": cwd,
            "window": window,
            "focused": true,
            "fullscreen": true
        }))
    })
}

fn computer_focus_window(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let window_id = text_argument(args, "window_id")?;
    with_computer_session(context, |session| session.focus(window_id))?;
    Ok(json!({"success":true,"window_id":window_id,"focused":true}))
}

fn computer_set_fullscreen(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let window_id = text_argument(args, "window_id")?;
    let fullscreen = args["fullscreen"]
        .as_bool()
        .ok_or("fullscreen is required")?;
    with_computer_session(context, |session| {
        session.set_fullscreen(window_id, fullscreen)
    })?;
    Ok(json!({"success":true,"window_id":window_id,"fullscreen":fullscreen}))
}

fn computer_pointer(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let window_id = text_argument(args, "window_id")?;
    let action = text_argument(args, "action")?;
    let button = args["button"].as_str().unwrap_or("left");
    let coordinates = match (args["x"].as_u64(), args["y"].as_u64()) {
        (Some(x), Some(y)) => Some((
            u32::try_from(x).map_err(|_| "x is too large")?,
            u32::try_from(y).map_err(|_| "y is too large")?,
        )),
        (None, None) => None,
        _ => return Err("x and y must be provided together".into()),
    };
    with_computer_session(context, |session| {
        let mut absolute = None;
        if action != "up" {
            let (x, y) = coordinates.ok_or("x and y are required for this pointer action")?;
            absolute = Some(session.move_pointer(window_id, x, y)?);
        }
        match action {
            "move" => {}
            "click" => session.click(window_id, button)?,
            "down" => session.button(window_id, button, true)?,
            "up" => session.button(window_id, button, false)?,
            "scroll" => session.scroll(
                window_id,
                args["horizontal"].as_i64().unwrap_or(0).clamp(-100, 100) as i32,
                args["vertical"].as_i64().unwrap_or(0).clamp(-100, 100) as i32,
            )?,
            _ => return Err("action must be move, click, down, up, or scroll".into()),
        }
        Ok(json!({
            "success":true,
            "window_id":window_id,
            "action":action,
            "button":button,
            "absolute_position":absolute.map(|(x,y)| json!({"x":x,"y":y}))
        }))
    })
}

fn computer_type(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let window_id = text_argument(args, "window_id")?;
    let text = text_argument(args, "text")?;
    if text.is_empty() || text.chars().count() > 10_000 {
        return Err("text must contain between 1 and 10,000 characters".into());
    }
    with_computer_session(context, |session| session.type_text(window_id, text))?;
    Ok(json!({
        "success":true,
        "window_id":window_id,
        "characters":text.chars().count()
    }))
}

fn computer_keys(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let window_id = text_argument(args, "window_id")?;
    let keys = args["keys"]
        .as_array()
        .ok_or("keys is required")?
        .iter()
        .map(|key| {
            key.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "Every key must be a string".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let action = args["action"].as_str().unwrap_or("press");
    with_computer_session(context, |session| session.keys(window_id, &keys, action))?;
    Ok(json!({"success":true,"window_id":window_id,"keys":keys,"action":action}))
}

fn computer_close_window(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let window_id = text_argument(args, "window_id")?;
    with_computer_session(context, |session| session.close(window_id))?;
    Ok(json!({"success":true,"window_id":window_id,"closed":true}))
}

const MAX_GENERATED_IMAGE_PIXELS: u64 = 8192 * 8192;
const MAX_REFERENCE_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageGenerationSpec {
    prompt: String,
    #[serde(default)]
    aspect_ratio: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    output_path: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    transparency: bool,
    #[serde(default)]
    exact_dimensions: bool,
    #[serde(default)]
    pixel_art: bool,
    #[serde(default)]
    reference_images: Vec<String>,
}

fn generate_image(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let spec: ImageGenerationSpec = serde_json::from_value(args.clone())
        .map_err(|error| format!("Invalid image generation request: {error}"))?;
    let prompt = spec.prompt.trim();
    if prompt.is_empty() {
        return Err("Image prompt cannot be empty".into());
    }
    let key = context
        .image_api_key
        .as_deref()
        .filter(|key| !key.trim().is_empty())
        .ok_or("OpenRouter image generation requires an API key")?;
    if context.image_model.trim().is_empty() {
        return Err("Configure an Image model in Settings → Models first".into());
    }
    let capabilities = context.image_capabilities.as_ref().ok_or(
        "Capabilities for the configured Image model are unavailable; refresh models and retry",
    )?;

    let mut request = json!({
        "model": context.image_model,
        "prompt": prompt
    });
    let attachment_id = Uuid::new_v4();
    let (output_path, output_name, output_format, requested_dimensions) = if context.work_mode {
        prepare_work_image_request(&spec, context, capabilities, &mut request)?
    } else {
        prepare_chat_image_request(&spec, capabilities, &mut request, attachment_id)?
    };
    add_reference_images(&spec, context, capabilities, &mut request)?;

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|error| format!("Could not initialize image generation client: {error}"))?;
    let response = client
        .post("https://openrouter.ai/api/v1/images")
        .bearer_auth(key)
        .header("X-OpenRouter-Title", "RECA Image Generation")
        .header("X-OpenRouter-Metadata", "enabled")
        .json(&request)
        .send()
        .map_err(|error| format!("Image generation request failed: {error}"))?;
    let status = response.status();
    let response_body = response
        .text()
        .map_err(|error| format!("Could not read image generation response: {error}"))?;
    if !status.is_success() {
        return Err(crate::provider::api_error(status.as_u16(), &response_body));
    }
    let response: Value = serde_json::from_str(&response_body)
        .map_err(|error| format!("Invalid image generation response: {error}"))?;
    let encoded = response
        .pointer("/data/0/b64_json")
        .and_then(Value::as_str)
        .ok_or("OpenRouter returned no image data")?;
    let encoded = encoded.rsplit_once(',').map_or(encoded, |(_, data)| data);
    let generated = BASE64
        .decode(encoded)
        .map_err(|error| format!("OpenRouter returned invalid base64 image data: {error}"))?;
    let finalized = finalize_generated_image(
        &generated,
        &output_format,
        requested_dimensions,
        context.work_mode && spec.exact_dimensions,
        spec.pixel_art,
        spec.transparency,
    )?;
    let width = finalized.width;
    let height = finalized.height;
    write_generated_image(
        &output_path,
        &finalized.bytes,
        attachment_id,
        spec.transparency,
    )?;
    let (usage, cost_usd) = image_response_usage(&response);
    let mime_type = image_mime_type(&output_format);
    let size = fs::metadata(&output_path)
        .map_err(|error| format!("Could not inspect the generated image: {error}"))?
        .len();
    let mut result = json!({
        "success": true,
        "dimensions": {"width": width, "height": height},
        "width": width,
        "height": height,
        "format": output_format,
        "mime_type": mime_type,
        "model": context.image_model,
        "cost": cost_usd,
        "size_bytes": size,
        "_reca_usage": usage
    });
    if context.work_mode {
        result["path"] = Value::String(output_path.display().to_string());
    } else {
        let attachment = Attachment {
            id: attachment_id,
            path: output_path,
            name: output_name,
            mime_type: mime_type.into(),
            kind: AttachmentKind::Image,
            size,
            width: Some(width),
            height: Some(height),
            duration_seconds: None,
            generation: Some(MediaGenerationMetadata {
                model: context.image_model.clone(),
                cost_usd,
            }),
        };
        result["attachment_id"] = Value::String(attachment_id.to_string());
        result["_reca_attachment"] = serde_json::to_value(attachment)
            .map_err(|error| format!("Could not register generated attachment: {error}"))?;
    }
    Ok(result)
}

fn prepare_chat_image_request(
    spec: &ImageGenerationSpec,
    capabilities: &ImageModelCapabilities,
    request: &mut Value,
    attachment_id: Uuid,
) -> Result<(PathBuf, String, String, Option<(u32, u32)>), String> {
    if spec.output_path.is_some()
        || spec.width.is_some()
        || spec.height.is_some()
        || spec.format.is_some()
        || spec.transparency
        || spec.exact_dimensions
        || spec.pixel_art
        || !spec.reference_images.is_empty()
    {
        return Err(
            "Chat image generation accepts only prompt, aspect_ratio, and provider-supported size"
                .into(),
        );
    }
    if let Some(aspect_ratio) = spec.aspect_ratio.as_deref() {
        if !matches!(aspect_ratio, "1:1" | "4:3" | "16:9") {
            return Err("Chat aspect_ratio must be 1:1, 4:3, or 16:9".into());
        }
        if !image_parameter_accepts(capabilities, "aspect_ratio", aspect_ratio) {
            return Err(format!(
                "The configured image model does not support aspect ratio {aspect_ratio}"
            ));
        }
        request["aspect_ratio"] = Value::String(aspect_ratio.into());
    }
    if let Some(size) = spec.size.as_deref() {
        if image_parameter_accepts(capabilities, "size", size) {
            request["size"] = Value::String(size.into());
        } else if image_parameter_accepts(capabilities, "resolution", size) {
            request["resolution"] = Value::String(size.into());
        } else {
            return Err(format!(
                "The configured image model does not advertise size {size}"
            ));
        }
    }
    if image_parameter_accepts(capabilities, "output_format", "png") {
        request["output_format"] = Value::String("png".into());
    }
    let name = format!("generated-image-{}.png", &attachment_id.to_string()[..8]);
    let directory = dirs::data_local_dir()
        .ok_or("No user data directory is available")?
        .join("reca")
        .join("attachments");
    fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create attachment storage: {error}"))?;
    Ok((
        directory.join(format!("{attachment_id}-{name}")),
        name,
        "png".into(),
        None,
    ))
}

fn prepare_work_image_request(
    spec: &ImageGenerationSpec,
    context: &ToolContext,
    capabilities: &ImageModelCapabilities,
    request: &mut Value,
) -> Result<(PathBuf, String, String, Option<(u32, u32)>), String> {
    if !matches!(
        context.filesystem_access,
        FilesystemAccess::Medium | FilesystemAccess::High
    ) {
        return Err("Work image generation requires Medium or High filesystem access".into());
    }
    let requested_path = spec
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or("output_path is required in Work mode")?;
    let (path, _) = safe_path(context, requested_path, true)?;
    if path.is_dir() {
        return Err("Image output path is a directory".into());
    }
    let parent = path.parent().ok_or("Image output path has no parent")?;
    if !parent.is_dir() {
        return Err(format!(
            "Image output directory does not exist: {}",
            parent.display()
        ));
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let inferred_format = match extension.as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpeg"),
        "webp" => Some("webp"),
        _ => None,
    };
    let format = spec
        .format
        .as_deref()
        .unwrap_or_else(|| inferred_format.unwrap_or("png"));
    if !matches!(format, "png" | "jpeg" | "webp") {
        return Err("format must be png, jpeg, or webp".into());
    }
    if let Some(inferred) = inferred_format
        && inferred != format
    {
        return Err(format!(
            "Output extension .{extension} conflicts with requested {format} format"
        ));
    }
    if spec.transparency {
        if format == "jpeg" {
            return Err("JPEG does not support transparency; use PNG or WebP".into());
        }
        if !image_parameter_accepts(capabilities, "background", "transparent") {
            return Err(
                "The configured image model does not support transparent backgrounds".into(),
            );
        }
        request["background"] = Value::String("transparent".into());
        // Model capabilities are a union of OpenRouter endpoints. Keep this
        // request on an endpoint that accepts every normalized field we send.
        request["provider"] = json!({"require_parameters":true});
        apply_transparent_output_format(capabilities, format, request)?;
    } else if image_parameter_accepts(capabilities, "output_format", format) {
        request["output_format"] = Value::String(format.into());
    }
    let dimensions = match (spec.width, spec.height) {
        (None, None) => None,
        (Some(width), Some(height)) => {
            if width == 0 || height == 0 || width > 8192 || height > 8192 {
                return Err("width and height must each be between 1 and 8192".into());
            }
            if u64::from(width) * u64::from(height) > MAX_GENERATED_IMAGE_PIXELS {
                return Err("Requested dimensions exceed RECA's 67-megapixel safety limit".into());
            }
            apply_provider_dimensions(request, capabilities, width, height);
            Some((width, height))
        }
        _ => return Err("width and height must be provided together".into()),
    };
    if spec.exact_dimensions && dimensions.is_none() {
        return Err("exact_dimensions requires width and height".into());
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Image output path must have a valid UTF-8 filename")?
        .to_owned();
    Ok((path, name, format.into(), dimensions))
}

fn image_parameter_accepts(capabilities: &ImageModelCapabilities, name: &str, value: &str) -> bool {
    let Some(descriptor) = capabilities.supported_parameters.get(name) else {
        return false;
    };
    match descriptor["type"].as_str() {
        Some("enum") => descriptor["values"].as_array().is_some_and(|values| {
            values
                .iter()
                .any(|candidate| candidate.as_str() == Some(value))
        }),
        Some("boolean") => true,
        _ => descriptor["values"].as_array().is_some_and(|values| {
            values
                .iter()
                .any(|candidate| candidate.as_str() == Some(value))
        }),
    }
}

fn apply_transparent_output_format(
    capabilities: &ImageModelCapabilities,
    final_format: &str,
    request: &mut Value,
) -> Result<(), String> {
    if !image_parameter_supported(capabilities, "output_format") {
        // Some endpoints expose the normalized background control but choose an
        // alpha-capable output implicitly. Do not send an unadvertised field;
        // the decoded provider result is still verified before it is written.
        return Ok(());
    }
    let provider_format = [final_format, "png", "webp"]
        .into_iter()
        .find(|format| image_parameter_accepts(capabilities, "output_format", format))
        .ok_or_else(|| {
            "The configured image model/provider does not support an alpha-capable PNG or WebP output format"
                .to_owned()
        })?;
    request["output_format"] = Value::String(provider_format.into());
    Ok(())
}

fn apply_provider_dimensions(
    request: &mut Value,
    capabilities: &ImageModelCapabilities,
    width: u32,
    height: u32,
) {
    let exact = format!("{width}x{height}");
    if image_parameter_accepts(capabilities, "size", &exact) {
        request["size"] = Value::String(exact);
        return;
    }
    let size_values = image_parameter_values(capabilities, "size");
    if let Some(size) = nearest_image_size(&size_values, width, height) {
        request["size"] = Value::String(size);
    } else if let Some(resolution) = nearest_resolution(
        &image_parameter_values(capabilities, "resolution"),
        width.max(height),
    ) {
        request["resolution"] = Value::String(resolution);
    }
    if let Some(aspect_ratio) = nearest_aspect_ratio(
        &image_parameter_values(capabilities, "aspect_ratio"),
        f64::from(width) / f64::from(height),
    ) {
        request["aspect_ratio"] = Value::String(aspect_ratio);
    }
}

fn nearest_image_size(values: &[String], width: u32, height: u32) -> Option<String> {
    values
        .iter()
        .filter_map(|value| {
            let (candidate_width, candidate_height) = value.split_once('x')?;
            let candidate_width = candidate_width.parse::<u32>().ok()?;
            let candidate_height = candidate_height.parse::<u32>().ok()?;
            let aspect_error = ((f64::from(candidate_width) / f64::from(candidate_height)).ln()
                - (f64::from(width) / f64::from(height)).ln())
            .abs();
            let area_error = ((f64::from(candidate_width) * f64::from(candidate_height)).ln()
                - (f64::from(width) * f64::from(height)).ln())
            .abs();
            Some((aspect_error * 4.0 + area_error, value.clone()))
        })
        .min_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, value)| value)
}

fn nearest_resolution(values: &[String], target: u32) -> Option<String> {
    values
        .iter()
        .filter_map(|value| {
            let normalized = value.trim().to_ascii_uppercase();
            let pixels = normalized
                .strip_suffix('K')
                .and_then(|number| number.parse::<f64>().ok())
                .map(|number| number * 1024.0)
                .or_else(|| normalized.parse::<f64>().ok())?;
            Some(((pixels - f64::from(target)).abs(), value.clone()))
        })
        .min_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, value)| value)
}

fn nearest_aspect_ratio(values: &[String], target: f64) -> Option<String> {
    values
        .iter()
        .filter_map(|value| {
            let (width, height) = value.split_once(':')?;
            let ratio = width.parse::<f64>().ok()? / height.parse::<f64>().ok()?;
            Some(((ratio.ln() - target.ln()).abs(), value.clone()))
        })
        .min_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, value)| value)
}

fn add_reference_images(
    spec: &ImageGenerationSpec,
    context: &ToolContext,
    capabilities: &ImageModelCapabilities,
    request: &mut Value,
) -> Result<(), String> {
    if spec.reference_images.is_empty() {
        return Ok(());
    }
    if !context.work_mode {
        return Err("Reference images are available only in Work mode".into());
    }
    if !capabilities.input_modalities.contains("image")
        && !image_parameter_supported(capabilities, "input_references")
    {
        return Err("The configured image model does not accept reference images".into());
    }
    let mut references = Vec::with_capacity(spec.reference_images.len());
    for requested in &spec.reference_images {
        let (path, _) = safe_path(context, requested, false)?;
        let metadata = fs::metadata(&path)
            .map_err(|error| format!("Could not inspect reference image: {error}"))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(format!(
                "Reference image is not a non-empty file: {}",
                path.display()
            ));
        }
        if metadata.len() > MAX_REFERENCE_IMAGE_BYTES {
            return Err(format!(
                "Reference image exceeds the 20 MiB limit: {}",
                path.display()
            ));
        }
        let bytes =
            fs::read(&path).map_err(|error| format!("Could not read reference image: {error}"))?;
        let format = image::guess_format(&bytes)
            .map_err(|error| format!("Invalid reference image {}: {error}", path.display()))?;
        image::load_from_memory_with_format(&bytes, format)
            .map_err(|error| format!("Invalid reference image {}: {error}", path.display()))?;
        let mime = match format {
            image::ImageFormat::Png => "image/png",
            image::ImageFormat::Jpeg => "image/jpeg",
            image::ImageFormat::Gif => "image/gif",
            image::ImageFormat::WebP => "image/webp",
            _ => {
                return Err(format!(
                    "Unsupported reference image format for {}",
                    path.display()
                ));
            }
        };
        references.push(json!({
            "type":"image_url",
            "image_url":{"url":format!("data:{mime};base64,{}", BASE64.encode(bytes))}
        }));
    }
    request["input_references"] = Value::Array(references);
    Ok(())
}

struct FinalizedGeneratedImage {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
}

fn finalize_generated_image(
    generated: &[u8],
    output_format: &str,
    requested_dimensions: Option<(u32, u32)>,
    exact_dimensions: bool,
    pixel_art: bool,
    transparency: bool,
) -> Result<FinalizedGeneratedImage, String> {
    let mut image = image::load_from_memory(generated)
        .map_err(|error| format!("OpenRouter returned an image RECA could not decode: {error}"))?;
    if u64::from(image.width()) * u64::from(image.height()) > MAX_GENERATED_IMAGE_PIXELS {
        return Err("Generated image exceeds RECA's 67-megapixel safety limit".into());
    }
    if transparency && !image_contains_transparency(&image) {
        return Err(
            "The image provider returned an opaque image even though transparency was requested; choose a model/provider that supports transparent backgrounds"
                .into(),
        );
    }
    if exact_dimensions
        && let Some((width, height)) = requested_dimensions
        && image.dimensions() != (width, height)
    {
        image = image.resize_exact(
            width,
            height,
            if pixel_art {
                image::imageops::FilterType::Nearest
            } else {
                image::imageops::FilterType::Lanczos3
            },
        );
    }
    if transparency && !image_contains_transparency(&image) {
        return Err(
            "Exact-dimension processing removed all transparent pixels from the generated image"
                .into(),
        );
    }
    let final_bytes = encode_generated_image(&image, output_format, transparency)?;
    let expected_format = match output_format {
        "png" => image::ImageFormat::Png,
        "jpeg" => image::ImageFormat::Jpeg,
        "webp" => image::ImageFormat::WebP,
        _ => return Err("Unsupported final image format".into()),
    };
    if image::guess_format(&final_bytes).ok() != Some(expected_format) {
        return Err(format!(
            "Final image validation failed: encoded bytes are not {output_format}"
        ));
    }
    let validated = image::load_from_memory(&final_bytes)
        .map_err(|error| format!("Final image validation failed after encoding: {error}"))?;
    let (width, height) = validated.dimensions();
    if let Some((requested_width, requested_height)) = requested_dimensions
        && exact_dimensions
        && (width, height) != (requested_width, requested_height)
    {
        return Err(format!(
            "Final image validation failed: expected {requested_width}×{requested_height}, decoded {width}×{height}"
        ));
    }
    validate_transparency(&validated, transparency, "Final image validation failed")?;
    Ok(FinalizedGeneratedImage {
        bytes: final_bytes,
        width,
        height,
    })
}

fn image_contains_transparency(image: &image::DynamicImage) -> bool {
    if let Some(pixels) = image.as_rgba8() {
        pixels.pixels().any(|pixel| pixel.0[3] < u8::MAX)
    } else if let Some(pixels) = image.as_luma_alpha8() {
        pixels.pixels().any(|pixel| pixel.0[1] < u8::MAX)
    } else if let Some(pixels) = image.as_rgba16() {
        pixels.pixels().any(|pixel| pixel.0[3] < u16::MAX)
    } else if let Some(pixels) = image.as_luma_alpha16() {
        pixels.pixels().any(|pixel| pixel.0[1] < u16::MAX)
    } else if let Some(pixels) = image.as_rgba32f() {
        pixels.pixels().any(|pixel| pixel.0[3] < 1.0)
    } else {
        false
    }
}

fn validate_transparency(
    image: &image::DynamicImage,
    transparency: bool,
    context: &str,
) -> Result<(), String> {
    if transparency && !image_contains_transparency(image) {
        return Err(format!(
            "{context}: output contains no transparent pixels even though transparency was requested"
        ));
    }
    Ok(())
}

fn encode_generated_image(
    image: &image::DynamicImage,
    format: &str,
    preserve_alpha: bool,
) -> Result<Vec<u8>, String> {
    let mut output = std::io::Cursor::new(Vec::new());
    match format {
        "png" => image
            .write_to(&mut output, image::ImageFormat::Png)
            .map_err(|error| format!("Could not encode generated PNG: {error}"))?,
        "jpeg" => {
            if preserve_alpha {
                return Err("JPEG cannot preserve requested image transparency".into());
            }
            image::DynamicImage::ImageRgb8(image.to_rgb8())
                .write_to(&mut output, image::ImageFormat::Jpeg)
                .map_err(|error| format!("Could not encode generated JPEG: {error}"))?;
        }
        "webp" => image
            .write_to(&mut output, image::ImageFormat::WebP)
            .map_err(|error| format!("Could not encode generated WebP: {error}"))?,
        _ => return Err(format!("Unsupported final image format: {format}")),
    }
    Ok(output.into_inner())
}

fn write_generated_image(
    path: &Path,
    bytes: &[u8],
    id: Uuid,
    transparency: bool,
) -> Result<(), String> {
    let parent = path.parent().ok_or("Image output path has no parent")?;
    let temporary = parent.join(format!(".reca-{id}.image.tmp"));
    if let Err(error) = fs::write(&temporary, bytes) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Could not write generated image: {error}"));
    }
    let written = match fs::read(&temporary) {
        Ok(written) => written,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "Could not reread generated image for validation: {error}"
            ));
        }
    };
    let written_image = match image::load_from_memory(&written) {
        Ok(image) => image,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "Written image failed final decode validation: {error}"
            ));
        }
    };
    if let Err(error) = validate_transparency(
        &written_image,
        transparency,
        "Written image failed transparency validation",
    ) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!(
            "Image generation succeeded, but RECA could not place the output at {}: {error}",
            path.display()
        ));
    }
    Ok(())
}

fn image_response_usage(response: &Value) -> (Usage, Option<f64>) {
    let number = |name: &str| {
        response
            .pointer(&format!("/usage/{name}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let cost = response
        .pointer("/usage/cost")
        .and_then(Value::as_f64)
        .or_else(|| {
            response
                .pointer("/usage/cost")
                .and_then(Value::as_str)
                .and_then(|value| value.parse().ok())
        });
    (
        Usage {
            codex: None,
            prompt_tokens: number("prompt_tokens"),
            completion_tokens: number("completion_tokens"),
            total_tokens: number("total_tokens"),
            cost: cost.unwrap_or(0.0),
        },
        cost,
    )
}

fn image_mime_type(format: &str) -> &'static str {
    match format {
        "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

const MIDI_TICKS_PER_BEAT: u16 = 480;
const MAX_MIDI_EVENTS: usize = 20_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MusicSpec {
    tempo_bpm: f64,
    #[serde(default)]
    time_signature: Option<TimeSignatureSpec>,
    #[serde(default)]
    tempo_changes: Vec<TempoChangeSpec>,
    #[serde(default)]
    tracks: Vec<MusicTrackSpec>,
    #[serde(default)]
    drums: Vec<DrumSpec>,
    #[serde(default)]
    output_filename: Option<String>,
    #[serde(default)]
    output_path: Option<String>,
    #[serde(default)]
    gain: Option<f64>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimeSignatureSpec {
    numerator: u8,
    denominator: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TempoChangeSpec {
    beat: f64,
    bpm: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MusicTrackSpec {
    #[serde(default)]
    name: Option<String>,
    instrument: u8,
    #[serde(default)]
    channel: Option<u8>,
    #[serde(default)]
    volume: Option<u8>,
    #[serde(default)]
    pan: Option<u8>,
    #[serde(default)]
    notes: Vec<NoteSpec>,
    #[serde(default)]
    chords: Vec<ChordSpec>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteSpec {
    pitch: u8,
    start_beat: f64,
    duration_beats: f64,
    #[serde(default)]
    velocity: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChordSpec {
    pitches: Vec<u8>,
    start_beat: f64,
    duration_beats: f64,
    #[serde(default)]
    velocity: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DrumSpec {
    pitch: u8,
    start_beat: f64,
    #[serde(default)]
    duration_beats: Option<f64>,
    #[serde(default)]
    velocity: Option<u8>,
}

struct MidiBuild {
    bytes: Vec<u8>,
    melodic_tracks: usize,
    notes: usize,
    duration_beats: f64,
}

struct MidiEvent {
    tick: u32,
    order: u8,
    data: Vec<u8>,
}

struct ProcessCapture {
    status: std::process::ExitStatus,
    timed_out: bool,
    stdout: String,
    stderr: String,
}

fn generate_music(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let spec: MusicSpec = serde_json::from_value(args.clone())
        .map_err(|error| format!("Invalid MIDI composition: {error}"))?;
    let midi = build_midi(&spec)?;
    let gain = spec.gain.unwrap_or(0.8);
    if !gain.is_finite() || !(0.0..=10.0).contains(&gain) {
        return Err("Invalid MIDI composition: gain must be between 0 and 10".into());
    }
    let timeout = spec.timeout_seconds.unwrap_or(120).clamp(1, 600);
    let attachment_id = Uuid::new_v4();
    let (path, name) = resolve_music_output(&spec, context, attachment_id)?;
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    validate_music_export(&extension)?;
    let parent = path
        .parent()
        .ok_or("Audio output path has no parent directory")?;
    if !parent.is_dir() {
        return Err(format!(
            "Audio output directory does not exist: {}",
            parent.display()
        ));
    }
    let soundfont = find_soundfont()?;
    let midi_path = parent.join(format!(".reca-{attachment_id}.mid"));
    let wave_path = parent.join(format!(".reca-{attachment_id}-render.wav"));
    let export_path = parent.join(format!(".reca-{attachment_id}-export.{extension}"));
    if let Err(error) = fs::write(&midi_path, &midi.bytes) {
        cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
        return Err(format!("Could not write validated MIDI file: {error}"));
    }

    let mut fluidsynth = Command::new("fluidsynth");
    fluidsynth
        .args(["-ni", "-F"])
        .arg(&wave_path)
        .args(["-T", "wav", "-r", "44100", "-g", &format!("{gain:.3}")])
        .arg(&soundfont)
        .arg(&midi_path);
    let rendered = match run_direct(fluidsynth, "FluidSynth", timeout) {
        Ok(output) => output,
        Err(error) => {
            cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
            return Err(error);
        }
    };
    if rendered.timed_out || !rendered.status.success() {
        cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
        return Err(process_error("FluidSynth", &rendered, timeout));
    }
    if fs::metadata(&wave_path).map_or(true, |metadata| !metadata.is_file() || metadata.len() == 0)
    {
        cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
        return Err(format!(
            "FluidSynth exited successfully, but rendered no non-empty WAV file.\nstderr:\n{}",
            nonempty_output(&rendered.stderr)
        ));
    }

    let final_temp = if matches!(extension.as_str(), "wav" | "wave") {
        wave_path.clone()
    } else {
        let mut ffmpeg = Command::new("ffmpeg");
        ffmpeg
            .args(["-nostdin", "-y", "-i"])
            .arg(&wave_path)
            .arg("-vn")
            .arg(&export_path);
        let converted = match run_direct(ffmpeg, "FFmpeg", timeout) {
            Ok(output) => output,
            Err(error) => {
                cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
                return Err(error);
            }
        };
        if converted.timed_out || !converted.status.success() {
            cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
            return Err(process_error("FFmpeg", &converted, timeout));
        }
        if fs::metadata(&export_path)
            .map_or(true, |metadata| !metadata.is_file() || metadata.len() == 0)
        {
            cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
            return Err(format!(
                "FFmpeg exited successfully, but the converted audio file is missing or empty.\nstderr:\n{}",
                nonempty_output(&converted.stderr)
            ));
        }
        export_path.clone()
    };
    if let Err(error) = fs::rename(&final_temp, &path) {
        cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
        return Err(format!(
            "Rendering succeeded, but RECA could not place the output at {}: {error}",
            path.display()
        ));
    }
    cleanup_music_temps(&[&midi_path, &wave_path, &export_path]);
    let metadata = fs::metadata(&path).map_err(|error| {
        format!("The renderer succeeded, but the output file cannot be inspected: {error}")
    })?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err("The renderer succeeded, but the output is not a non-empty file".into());
    }
    let (format, duration_seconds) = probe_audio(&path);
    let mime_type = audio_mime_type(&extension).to_owned();
    let attachment = Attachment {
        id: attachment_id,
        path: path.clone(),
        name: name.clone(),
        mime_type: mime_type.clone(),
        kind: AttachmentKind::Audio,
        size: metadata.len(),
        width: None,
        height: None,
        duration_seconds,
        generation: None,
    };
    Ok(json!({
        "success": true,
        "path": path,
        "filename": name,
        "format": format.unwrap_or(extension),
        "duration_seconds": duration_seconds,
        "size_bytes": metadata.len(),
        "mime_type": mime_type,
        "renderer": "FluidSynth",
        "soundfont": soundfont.file_name().and_then(|name| name.to_str()),
        "midi": {
            "ticks_per_beat": MIDI_TICKS_PER_BEAT,
            "melodic_tracks": midi.melodic_tracks,
            "note_events": midi.notes,
            "duration_beats": midi.duration_beats
        },
        "attachment_id": attachment_id,
        "_reca_attachment": attachment
    }))
}

fn resolve_music_output(
    spec: &MusicSpec,
    context: &ToolContext,
    attachment_id: Uuid,
) -> Result<(PathBuf, String), String> {
    if let Some(requested) = spec
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !context.work_mode
            || !matches!(
                context.filesystem_access,
                FilesystemAccess::Medium | FilesystemAccess::High
            )
        {
            return Err(
                "output_path requires Work mode with Medium or High filesystem access".into(),
            );
        }
        let (path, _) = safe_path(context, requested, true)?;
        if path.is_dir() {
            return Err("Audio output path is a directory".into());
        }
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or("Audio output path must have a valid UTF-8 filename")?
            .to_owned();
        validate_audio_filename(&name)?;
        Ok((path, name))
    } else {
        let name = spec
            .output_filename
            .as_deref()
            .unwrap_or("generated-music.wav")
            .trim();
        validate_audio_filename(name)?;
        let directory = dirs::data_local_dir()
            .ok_or("No user data directory is available")?
            .join("reca")
            .join("attachments");
        fs::create_dir_all(&directory)
            .map_err(|error| format!("Could not create attachment storage: {error}"))?;
        Ok((
            directory.join(format!("{attachment_id}-{name}")),
            name.to_owned(),
        ))
    }
}

fn validate_music_export(extension: &str) -> Result<(), String> {
    if matches!(
        extension,
        "wav"
            | "wave"
            | "mp3"
            | "ogg"
            | "oga"
            | "opus"
            | "flac"
            | "m4a"
            | "aac"
            | "webm"
            | "aiff"
            | "aif"
    ) {
        Ok(())
    } else {
        Err(format!(
            "Unsupported music export format '.{extension}'; use wav, mp3, ogg, opus, flac, m4a, aac, webm, aiff, or aif"
        ))
    }
}

fn run_direct(mut command: Command, label: &str, timeout: u64) -> Result<ProcessCapture, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start {label}: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("Could not capture {label} stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("Could not capture {label} stderr"))?;
    let out_thread = std::thread::spawn(move || bounded_read(stdout));
    let err_thread = std::thread::spawn(move || bounded_read(stderr));
    let started = std::time::Instant::now();
    let (status, timed_out) = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("Could not wait for {label}: {error}"))?
        {
            break (status, false);
        }
        if started.elapsed() >= Duration::from_secs(timeout) {
            let _ = child.kill();
            break (
                child
                    .wait()
                    .map_err(|error| format!("Could not stop {label}: {error}"))?,
                true,
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    Ok(ProcessCapture {
        status,
        timed_out,
        stdout: out_thread
            .join()
            .map_err(|_| format!("{label} stdout capture failed"))?,
        stderr: err_thread
            .join()
            .map_err(|_| format!("{label} stderr capture failed"))?,
    })
}

fn process_error(label: &str, output: &ProcessCapture, timeout: u64) -> String {
    let reason = if output.timed_out {
        format!("{label} timed out after {timeout} seconds")
    } else {
        format!(
            "{label} exited with status {}",
            output.status.code().unwrap_or(-1)
        )
    };
    format!(
        "{reason}\nstderr:\n{}{}",
        nonempty_output(&output.stderr),
        if output.stdout.trim().is_empty() {
            String::new()
        } else {
            format!("\nstdout:\n{}", output.stdout.trim())
        }
    )
}

fn nonempty_output(output: &str) -> &str {
    if output.trim().is_empty() {
        "(empty)"
    } else {
        output.trim()
    }
}

fn cleanup_music_temps(paths: &[&Path]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}

fn build_midi(spec: &MusicSpec) -> Result<MidiBuild, String> {
    validate_number("tempo_bpm", spec.tempo_bpm, 20.0, 400.0)?;
    if spec.tracks.len() > 15 {
        return Err("Invalid MIDI composition: at most 15 melodic tracks are allowed".into());
    }
    if spec.tempo_changes.len() > 128 {
        return Err("Invalid MIDI composition: at most 128 tempo changes are allowed".into());
    }
    let signature = spec.time_signature.as_ref();
    let numerator = signature.map_or(4, |value| value.numerator);
    let denominator = signature.map_or(4, |value| value.denominator);
    if !(1..=32).contains(&numerator) || !matches!(denominator, 1 | 2 | 4 | 8 | 16 | 32) {
        return Err(
            "Invalid MIDI composition: time signature must use numerator 1–32 and a power-of-two denominator from 1–32"
                .into(),
        );
    }

    let mut tempo_events = vec![MidiEvent {
        tick: 0,
        order: 0,
        data: vec![
            0xff,
            0x58,
            0x04,
            numerator,
            denominator.trailing_zeros() as u8,
            24,
            8,
        ],
    }];
    tempo_events.push(tempo_event(0, spec.tempo_bpm)?);
    for change in &spec.tempo_changes {
        validate_number("tempo change beat", change.beat, 0.0, 10_000.0)?;
        validate_number("tempo change bpm", change.bpm, 20.0, 400.0)?;
        tempo_events.push(tempo_event(beat_to_tick(change.beat)?, change.bpm)?);
    }

    let mut used_channels = std::collections::HashSet::new();
    let mut channels = Vec::with_capacity(spec.tracks.len());
    for track in &spec.tracks {
        if let Some(channel) = track.channel {
            if !(1..=16).contains(&channel) || channel == 10 {
                return Err(
                    "Invalid MIDI composition: melodic track channels must be 1–16 except drum channel 10"
                        .into(),
                );
            }
            let channel = channel - 1;
            if !used_channels.insert(channel) {
                return Err(format!(
                    "Invalid MIDI composition: MIDI channel {} is assigned to more than one track",
                    channel + 1
                ));
            }
            channels.push(channel);
        } else {
            channels.push(u8::MAX);
        }
    }
    for channel in &mut channels {
        if *channel != u8::MAX {
            continue;
        }
        *channel = (0_u8..16)
            .find(|candidate| *candidate != 9 && used_channels.insert(*candidate))
            .ok_or("Invalid MIDI composition: no melodic MIDI channels remain")?;
    }

    let mut tracks = vec![midi_track_chunk(tempo_events)?];
    let mut note_count = 0_usize;
    let mut duration_beats = 0.0_f64;
    for (index, (track, channel)) in spec.tracks.iter().zip(channels).enumerate() {
        if track.instrument > 127
            || track.volume.unwrap_or(100) > 127
            || track.pan.unwrap_or(64) > 127
        {
            return Err(format!(
                "Invalid MIDI composition: track {} instrument, volume, and pan must be MIDI values from 0–127",
                index + 1
            ));
        }
        if track.notes.len() > 10_000 || track.chords.len() > 2_000 {
            return Err(format!(
                "Invalid MIDI composition: track {} exceeds the note or chord limit",
                index + 1
            ));
        }
        let mut events = Vec::new();
        let name = track.name.as_deref().unwrap_or("Instrument").trim();
        if name.chars().count() > 80 {
            return Err(format!(
                "Invalid MIDI composition: track {} name exceeds 80 characters",
                index + 1
            ));
        }
        events.push(MidiEvent {
            tick: 0,
            order: 0,
            data: midi_meta_text(0x03, name.as_bytes())?,
        });
        events.extend([
            MidiEvent {
                tick: 0,
                order: 1,
                data: vec![0xc0 | channel, track.instrument],
            },
            MidiEvent {
                tick: 0,
                order: 1,
                data: vec![0xb0 | channel, 7, track.volume.unwrap_or(100)],
            },
            MidiEvent {
                tick: 0,
                order: 1,
                data: vec![0xb0 | channel, 10, track.pan.unwrap_or(64)],
            },
        ]);
        for note in &track.notes {
            add_note_events(&mut events, note, channel, "note")?;
            duration_beats = duration_beats.max(note.start_beat + note.duration_beats);
            note_count += 1;
        }
        for chord in &track.chords {
            if !(2..=16).contains(&chord.pitches.len()) {
                return Err(format!(
                    "Invalid MIDI composition: every chord on track {} must contain 2–16 pitches",
                    index + 1
                ));
            }
            for pitch in &chord.pitches {
                let note = NoteSpec {
                    pitch: *pitch,
                    start_beat: chord.start_beat,
                    duration_beats: chord.duration_beats,
                    velocity: Some(chord.velocity.unwrap_or(88)),
                };
                add_note_events(&mut events, &note, channel, "chord")?;
                note_count += 1;
            }
            duration_beats = duration_beats.max(chord.start_beat + chord.duration_beats);
        }
        tracks.push(midi_track_chunk(events)?);
    }
    if spec.drums.len() > 10_000 {
        return Err("Invalid MIDI composition: at most 10,000 drum events are allowed".into());
    }
    if !spec.drums.is_empty() {
        let mut events = vec![MidiEvent {
            tick: 0,
            order: 0,
            data: midi_meta_text(0x03, b"Drums")?,
        }];
        for drum in &spec.drums {
            let duration = drum.duration_beats.unwrap_or(0.125);
            let note = NoteSpec {
                pitch: drum.pitch,
                start_beat: drum.start_beat,
                duration_beats: duration,
                velocity: Some(drum.velocity.unwrap_or(100)),
            };
            add_note_events(&mut events, &note, 9, "drum")?;
            duration_beats = duration_beats.max(drum.start_beat + duration);
            note_count += 1;
        }
        tracks.push(midi_track_chunk(events)?);
    }
    if note_count == 0 {
        return Err(
            "Invalid MIDI composition: add at least one note, chord pitch, or drum event".into(),
        );
    }
    if note_count > MAX_MIDI_EVENTS {
        return Err(format!(
            "Invalid MIDI composition: {note_count} notes exceeds the {MAX_MIDI_EVENTS}-note limit"
        ));
    }
    for change in &spec.tempo_changes {
        if change.beat > duration_beats {
            return Err(format!(
                "Invalid MIDI composition: tempo change at beat {} occurs after the final note at beat {duration_beats}",
                change.beat
            ));
        }
    }
    let estimated_seconds = estimated_midi_duration(spec, duration_beats);
    if estimated_seconds > 1_800.0 {
        return Err(format!(
            "Invalid MIDI composition: estimated duration is {:.1} seconds; the maximum is 1800 seconds",
            estimated_seconds
        ));
    }

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6_u32.to_be_bytes());
    bytes.extend_from_slice(&1_u16.to_be_bytes());
    bytes.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    bytes.extend_from_slice(&MIDI_TICKS_PER_BEAT.to_be_bytes());
    for track in tracks {
        bytes.extend_from_slice(&track);
    }
    Ok(MidiBuild {
        bytes,
        melodic_tracks: spec.tracks.len(),
        notes: note_count,
        duration_beats,
    })
}

fn estimated_midi_duration(spec: &MusicSpec, final_beat: f64) -> f64 {
    let mut changes = spec
        .tempo_changes
        .iter()
        .map(|change| (change.beat, change.bpm))
        .collect::<Vec<_>>();
    changes.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut seconds = 0.0;
    let mut previous_beat = 0.0;
    let mut bpm = spec.tempo_bpm;
    for (beat, next_bpm) in changes {
        seconds += (beat - previous_beat).max(0.0) * 60.0 / bpm;
        previous_beat = beat;
        bpm = next_bpm;
    }
    seconds + (final_beat - previous_beat).max(0.0) * 60.0 / bpm
}

fn validate_number(name: &str, value: f64, minimum: f64, maximum: f64) -> Result<(), String> {
    if !value.is_finite() || !(minimum..=maximum).contains(&value) {
        Err(format!(
            "Invalid MIDI composition: {name} must be between {minimum} and {maximum}"
        ))
    } else {
        Ok(())
    }
}

fn beat_to_tick(beat: f64) -> Result<u32, String> {
    validate_number("beat timing", beat, 0.0, 10_000.0)?;
    Ok((beat * f64::from(MIDI_TICKS_PER_BEAT)).round() as u32)
}

fn tempo_event(tick: u32, bpm: f64) -> Result<MidiEvent, String> {
    validate_number("tempo", bpm, 20.0, 400.0)?;
    let micros = (60_000_000.0 / bpm).round() as u32;
    Ok(MidiEvent {
        tick,
        order: 1,
        data: vec![
            0xff,
            0x51,
            0x03,
            ((micros >> 16) & 0xff) as u8,
            ((micros >> 8) & 0xff) as u8,
            (micros & 0xff) as u8,
        ],
    })
}

fn add_note_events(
    events: &mut Vec<MidiEvent>,
    note: &NoteSpec,
    channel: u8,
    kind: &str,
) -> Result<(), String> {
    if note.pitch > 127 {
        return Err(format!(
            "Invalid MIDI composition: {kind} pitch must be 0–127"
        ));
    }
    validate_number(
        &format!("{kind} start_beat"),
        note.start_beat,
        0.0,
        10_000.0,
    )?;
    validate_number(
        &format!("{kind} duration_beats"),
        note.duration_beats,
        f64::EPSILON,
        10_000.0,
    )?;
    let velocity = note.velocity.unwrap_or(96);
    if !(1..=127).contains(&velocity) {
        return Err(format!(
            "Invalid MIDI composition: {kind} velocity must be 1–127"
        ));
    }
    let start = beat_to_tick(note.start_beat)?;
    let end = beat_to_tick(note.start_beat + note.duration_beats)?;
    if end <= start {
        return Err(format!(
            "Invalid MIDI composition: {kind} duration is shorter than one MIDI tick"
        ));
    }
    events.extend([
        MidiEvent {
            tick: start,
            order: 3,
            data: vec![0x90 | channel, note.pitch, velocity],
        },
        MidiEvent {
            tick: end,
            order: 2,
            data: vec![0x80 | channel, note.pitch, 0],
        },
    ]);
    Ok(())
}

fn midi_meta_text(kind: u8, text: &[u8]) -> Result<Vec<u8>, String> {
    let length = u32::try_from(text.len())
        .map_err(|_| "Invalid MIDI composition: metadata text is too long")?;
    let mut data = vec![0xff, kind];
    write_variable_length(length, &mut data);
    data.extend_from_slice(text);
    Ok(data)
}

fn midi_track_chunk(mut events: Vec<MidiEvent>) -> Result<Vec<u8>, String> {
    events.sort_by_key(|event| (event.tick, event.order));
    let mut body = Vec::new();
    let mut previous_tick = 0_u32;
    for event in events {
        write_variable_length(event.tick.saturating_sub(previous_tick), &mut body);
        body.extend_from_slice(&event.data);
        previous_tick = event.tick;
    }
    body.extend_from_slice(&[0x00, 0xff, 0x2f, 0x00]);
    let length = u32::try_from(body.len())
        .map_err(|_| "Invalid MIDI composition: encoded track is too large")?;
    let mut chunk = Vec::with_capacity(body.len() + 8);
    chunk.extend_from_slice(b"MTrk");
    chunk.extend_from_slice(&length.to_be_bytes());
    chunk.extend_from_slice(&body);
    Ok(chunk)
}

fn write_variable_length(mut value: u32, output: &mut Vec<u8>) {
    let mut buffer = value & 0x7f;
    while {
        value >>= 7;
        value != 0
    } {
        buffer <<= 8;
        buffer |= (value & 0x7f) | 0x80;
    }
    loop {
        output.push((buffer & 0xff) as u8);
        if buffer & 0x80 == 0 {
            break;
        }
        buffer >>= 8;
    }
}

fn find_soundfont() -> Result<PathBuf, String> {
    if let Some(configured) = std::env::var_os("RECA_SOUNDFONT") {
        let path = PathBuf::from(configured);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "FluidSynth SoundFont configured by RECA_SOUNDFONT does not exist: {}",
            path.display()
        ));
    }
    let mut candidates = vec![
        PathBuf::from("/usr/share/sounds/sf2/FluidR3_GM.sf2"),
        PathBuf::from("/usr/share/sounds/sf2/default-GM.sf2"),
        PathBuf::from("/usr/share/soundfonts/default.sf2"),
        PathBuf::from("/usr/share/soundfonts/FluidR3_GM.sf2"),
        PathBuf::from("/usr/local/share/soundfonts/default.sf2"),
    ];
    if let Some(home) = dirs::home_dir() {
        candidates.extend([
            home.join(".local/share/sounds/sf2/default-GM.sf2"),
            home.join(".local/share/soundfonts/default.sf2"),
            home.join(".nix-profile/share/soundfonts/default.sf2"),
        ]);
    }
    if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
        return Ok(path);
    }
    let mut search_roots = vec![
        PathBuf::from("/usr/share/sounds/sf2"),
        PathBuf::from("/usr/share/sounds/sf3"),
        PathBuf::from("/usr/share/soundfonts"),
        PathBuf::from("/run/current-system/sw/share/soundfonts"),
    ];
    if let Some(home) = dirs::home_dir() {
        search_roots.extend([
            home.join(".local/share/sounds/sf2"),
            home.join(".local/share/sounds/sf3"),
            home.join(".local/share/soundfonts"),
            home.join(".nix-profile/share/soundfonts"),
        ]);
    }
    for root in search_roots.into_iter().filter(|root| root.is_dir()) {
        if let Some(path) = WalkDir::new(root)
            .max_depth(3)
            .into_iter()
            .filter_map(Result::ok)
            .map(|entry| entry.into_path())
            .find(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| {
                            extension.eq_ignore_ascii_case("sf2")
                                || extension.eq_ignore_ascii_case("sf3")
                        })
            })
        {
            return Ok(path);
        }
    }
    Err("FluidSynth requires a General MIDI SoundFont. Install an .sf2/.sf3 SoundFont in a standard system location or set RECA_SOUNDFONT to its path.".into())
}

fn validate_audio_filename(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 255 {
        return Err("output filename must contain between 1 and 255 bytes".into());
    }
    let path = Path::new(name);
    if path.file_name().and_then(|value| value.to_str()) != Some(name)
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("output_filename must be a filename, not a path".into());
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or("audio output filename must include an extension")?;
    if extension.len() > 12
        || !extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        return Err("audio output extension must be 1–12 ASCII letters or digits".into());
    }
    Ok(())
}

fn audio_mime_type(extension: &str) -> &'static str {
    match extension {
        "wav" | "wave" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "flac" => "audio/flac",
        "m4a" | "aac" => "audio/aac",
        "webm" => "audio/webm",
        "aiff" | "aif" => "audio/aiff",
        _ => "application/octet-stream",
    }
}

fn probe_audio(path: &Path) -> (Option<String>, Option<f64>) {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=format_name,duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output();
    let Ok(output) = output else {
        return (None, None);
    };
    if !output.status.success() {
        return (None, None);
    }
    let Ok(value) = serde_json::from_slice::<Value>(&output.stdout) else {
        return (None, None);
    };
    let format = value["format"]["format_name"].as_str().map(str::to_owned);
    let duration = value["format"]["duration"]
        .as_str()
        .and_then(|duration| duration.parse::<f64>().ok())
        .filter(|duration| duration.is_finite() && *duration >= 0.0);
    (format, duration)
}

fn bounded_read(mut reader: impl Read) -> String {
    const LIMIT: usize = 64 * 1024;
    let mut captured = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let remaining = LIMIT.saturating_sub(captured.len());
                captured.extend_from_slice(&buffer[..count.min(remaining)]);
                truncated |= count > remaining;
            }
        }
    }
    if truncated {
        let _ = captured.write_all(b"\n... output truncated at 64 KiB ...");
    }
    String::from_utf8_lossy(&captured).into_owned()
}
pub fn display_call(name: &str, arguments: &str) -> String {
    let args: Value = serde_json::from_str(arguments).unwrap_or_default();
    match name {
        "generate_music" => format!(
            "Generate music {}",
            args["output_path"]
                .as_str()
                .or_else(|| args["output_filename"].as_str())
                .unwrap_or("generated-audio.wav")
        ),
        "generate_image" => format!(
            "Generate image {}",
            args["output_path"]
                .as_str()
                .unwrap_or("conversation attachment")
        ),
        "read_file" => format!("Read {}", args["path"].as_str().unwrap_or("file")),
        "list_directory" => format!("Listed {}", args["path"].as_str().unwrap_or(".")),
        "search_files" => format!("Searched for “{}”", args["query"].as_str().unwrap_or("")),
        "create_file" => format!("Create {}", args["path"].as_str().unwrap_or("file")),
        "write_file" => format!("Write {}", args["path"].as_str().unwrap_or("file")),
        "edit_file" => format!("Edit {}", args["path"].as_str().unwrap_or("file")),
        "create_directory" => format!(
            "Create directory {}",
            args["path"].as_str().unwrap_or("directory")
        ),
        "get_time" => "Checked the time".into(),
        "conversation_search" => format!(
            "Searched conversations for “{}”",
            args["query"].as_str().unwrap_or("")
        ),
        "conversation_overview" => "Read conversation overview".into(),
        "conversation_search_messages" => "Searched original conversation messages".into(),
        "conversation_read_range" => "Read original conversation range".into(),
        "web_search" => format!(
            "Searched the web for “{}”",
            args["query"].as_str().unwrap_or("")
        ),
        "fetch_url" => format!("Fetched {}", args["url"].as_str().unwrap_or("URL")),
        "set_conversation_title" => "Named the conversation".into(),
        "memory_search" => "Searched memory".into(),
        "memory_inspect" => format!("Inspected memory {}", args["id"].as_str().unwrap_or("")),
        "memory_add" => format!(
            "Save memory: {}",
            preview(args["content"].as_str().unwrap_or(""))
        ),
        "memory_update" => format!(
            "Update memory {}{}",
            args["id"].as_str().unwrap_or(""),
            args["content"]
                .as_str()
                .map(|c| format!(": {}", preview(c)))
                .unwrap_or_default()
        ),
        "memory_forget" | "memory_delete" => {
            format!("Forget memory {}", args["id"].as_str().unwrap_or(""))
        }
        _ => name.into(),
    }
}

pub fn workspace_changes(workspace: &Path) -> Vec<WorkFileChange> {
    let mut changes = BTreeMap::<String, (u64, u64)>::new();
    let diff = Command::new("git")
        .args(["-C"])
        .arg(workspace)
        .args(["diff", "--numstat", "HEAD", "--", "."])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .or_else(|| {
            Command::new("git")
                .args(["-C"])
                .arg(workspace)
                .args(["diff", "--numstat", "--", "."])
                .output()
                .ok()
                .filter(|output| output.status.success())
        });
    if let Some(output) = diff {
        for line in String::from_utf8_lossy(&output.stdout)
            .lines()
            .take(MAX_RESULTS)
        {
            let mut columns = line.splitn(3, '\t');
            let added = columns.next().and_then(|value| value.parse().ok());
            let removed = columns.next().and_then(|value| value.parse().ok());
            let path = columns.next().unwrap_or("").trim();
            if !path.is_empty() {
                changes.insert(path.to_owned(), (added.unwrap_or(0), removed.unwrap_or(0)));
            }
        }
    }
    if let Ok(output) = Command::new("git")
        .args(["-C"])
        .arg(workspace)
        .args(["ls-files", "--others", "--exclude-standard", "--", "."])
        .output()
        && output.status.success()
    {
        for path in String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .take(MAX_RESULTS.saturating_sub(changes.len()))
        {
            let path_on_disk = workspace.join(path);
            let added = fs::metadata(&path_on_disk)
                .ok()
                .filter(|metadata| metadata.len() <= MAX_FILE_BYTES)
                .and_then(|_| fs::read_to_string(path_on_disk).ok())
                .map(|content| content.lines().count().max(1) as u64)
                .unwrap_or(0);
            changes.entry(path.to_owned()).or_insert((added, 0));
        }
    }
    changes
        .into_iter()
        .map(|(path, (added, removed))| WorkFileChange {
            path,
            added,
            removed,
        })
        .collect()
}

fn preview(value: &str) -> String {
    let mut text = value.replace('\n', " ");
    if text.chars().count() > 80 {
        text = text.chars().take(79).collect::<String>() + "…";
    }
    text
}
fn conversation_overview(args: &Value) -> Result<Value, String> {
    let id = args["conversation_id"]
        .as_str()
        .ok_or("conversation_id is required")?;
    let overview = recall::overview(id)
        .map_err(|e| e.to_string())?
        .ok_or("conversation overview not found")?;
    let chunks = recall::chunks_for(id).map_err(|e| e.to_string())?;
    Ok(
        json!({"overview":overview,"chunks":chunks.into_iter().take(25).collect::<Vec<_>>(),"progressive_retrieval":"Use conversation_search_messages next if the summaries are insufficient, then conversation_read_range for bounded source context."}),
    )
}

fn workspace_name(context: &ToolContext) -> String {
    context
        .workspace_roots
        .first()
        .cloned()
        .unwrap_or_default()
        .canonicalize()
        .unwrap_or_else(|_| context.workspace_roots.first().cloned().unwrap_or_default())
        .to_string_lossy()
        .into_owned()
}
fn memory_search(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let preset_id = context
        .preset_id
        .as_deref()
        .ok_or("memory access requires an active preset")?;
    let query = args["query"].as_str().ok_or("query is required")?;
    let scope = args["scope"].as_str().unwrap_or("all");
    let kind = args["type"].as_str().or_else(|| args["kind"].as_str());
    let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;
    let workspace = workspace_name(context);
    let ranked = memory::retrieve(
        query,
        Some(&workspace),
        Some(&context.source_chat_id),
        preset_id,
        100,
        context.work_mode,
    )
    .map_err(|e| e.to_string())?;
    let items = ranked
        .into_iter()
        .filter(|ranked| scope == "all" || ranked.memory.scope == scope)
        .filter(|ranked| kind.is_none_or(|k| ranked.memory.kind.eq_ignore_ascii_case(k)))
        .take(limit)
        .map(|ranked| json!({"memory":ranked.memory,"relevance_score":ranked.score}))
        .collect::<Vec<_>>();
    let ids = items
        .iter()
        .filter_map(|item| {
            item.pointer("/memory/id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    let _ = memory::mark_retrieved(&ids, preset_id);
    Ok(json!({"query":query,"results":items,"retrieval":"local hybrid lexical + semantic"}))
}
fn memory_inspect(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let preset_id = context
        .preset_id
        .as_deref()
        .ok_or("memory access requires an active preset")?;
    let id = args["id"].as_str().ok_or("id is required")?;
    let memory = memory::inspect(id, preset_id)
        .map_err(|e| e.to_string())?
        .ok_or("memory not found")?;
    Ok(json!({
        "memory":memory,
        "next_step":"If exact historical detail is needed, use conversation_overview or conversation_search_messages with a source_conversation_id, then conversation_read_range."
    }))
}
fn memory_add(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let preset_id = context
        .preset_id
        .as_deref()
        .ok_or("memory access requires an active preset")?;
    let workspace = workspace_name(context);
    let memory_type = args["type"]
        .as_str()
        .or_else(|| args["kind"].as_str())
        .and_then(memory::MemoryType::parse)
        .ok_or("valid type is required")?;
    let scope = args["scope"]
        .as_str()
        .and_then(memory::MemoryScope::parse)
        .ok_or("valid scope is required")?;
    let candidate = memory::MemoryCandidate {
        content: args["content"]
            .as_str()
            .ok_or("content is required")?
            .into(),
        memory_type,
        scope,
        scope_key: None,
        confidence: args["confidence"].as_f64().unwrap_or(1.0),
        importance: args["importance"]
            .as_i64()
            .ok_or("importance is required")?,
        keywords: string_array(&args["keywords"]),
        entities: string_array(&args["entities"]),
        source_message_ids: string_array(&args["source_message_ids"]),
        supersedes: vec![],
        expires_in_days: None,
        explicit_user_evidence: true,
    };
    let item = memory::remember_explicit(
        &candidate,
        &context.source_chat_id,
        preset_id,
        Some(&workspace),
    )
    .map_err(|e| e.to_string())?;
    serde_json::to_value(item).map_err(|e| e.to_string())
}
fn memory_update(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let preset_id = context
        .preset_id
        .as_deref()
        .ok_or("memory access requires an active preset")?;
    let id = args["id"].as_str().ok_or("id is required")?;
    let old = memory::get(id, preset_id)
        .map_err(|e| e.to_string())?
        .ok_or("memory not found")?;
    let workspace = workspace_name(context);
    let source_message_ids = string_array(&args["source_message_ids"]);
    let item = memory::correct(
        id,
        preset_id,
        args["content"].as_str().unwrap_or(&old.content),
        args["scope"].as_str().unwrap_or(&old.scope),
        Some(&workspace),
        args["type"]
            .as_str()
            .or_else(|| args["kind"].as_str())
            .unwrap_or(&old.kind),
        args["importance"].as_i64().unwrap_or(old.importance),
        args["confidence"].as_f64().unwrap_or(1.0),
        &args
            .get("keywords")
            .map(string_array)
            .unwrap_or_else(|| old.keywords.clone()),
        &context.source_chat_id,
        &source_message_ids,
    )
    .map_err(|e| e.to_string())?
    .ok_or("memory not found")?;
    serde_json::to_value(item).map_err(|e| e.to_string())
}
fn string_array(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}
fn memory_forget(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let preset_id = context
        .preset_id
        .as_deref()
        .ok_or("memory access requires an active preset")?;
    let id = args["id"].as_str().ok_or("id is required")?;
    Ok(json!({"forgotten":memory::forget(id, preset_id).map_err(|e|e.to_string())?}))
}

fn safe_path(
    context: &ToolContext,
    requested: &str,
    may_not_exist: bool,
) -> Result<(PathBuf, PathBuf), String> {
    if requested.is_empty() {
        return Err("path cannot be empty".into());
    }
    if Path::new(requested)
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err("Path traversal is not allowed".into());
    }
    for configured_root in &context.workspace_roots {
        let root = configured_root
            .canonicalize()
            .map_err(|e| format!("Workspace unavailable: {e}"))?;
        let joined = if Path::new(requested).is_absolute() {
            PathBuf::from(requested)
        } else {
            root.join(requested)
        };
        let resolved = if joined.exists() {
            joined
                .canonicalize()
                .map_err(|e| format!("Path unavailable: {e}"))?
        } else if may_not_exist {
            let mut ancestor = joined.as_path();
            let mut missing = Vec::new();
            while !ancestor.exists() {
                let name = ancestor
                    .file_name()
                    .ok_or("Path has no existing ancestor")?;
                missing.push(name.to_os_string());
                ancestor = ancestor.parent().ok_or("Path has no existing ancestor")?;
            }
            let mut path = ancestor
                .canonicalize()
                .map_err(|e| format!("Path unavailable: {e}"))?;
            for part in missing.into_iter().rev() {
                path.push(part);
            }
            path
        } else {
            continue;
        };
        if resolved.starts_with(&root) {
            return Ok((resolved, root));
        }
    }
    Err("Path is outside the allowed workspace roots".into())
}
fn browse_directories(args: &Value) -> Result<Value, String> {
    let requested = args["path"].as_str().ok_or("path is required")?.trim();
    let requested = Path::new(requested);
    if !requested.is_absolute() {
        return Err("path must be absolute".into());
    }
    let path = requested
        .canonicalize()
        .map_err(|error| format!("Directory unavailable: {error}"))?;
    if !path.is_dir() {
        return Err("Path is not a directory".into());
    }
    let mut directories = Vec::new();
    for entry in
        fs::read_dir(&path).map_err(|error| format!("Could not list directory: {error}"))?
    {
        let entry = entry.map_err(|error| format!("Could not read directory entry: {error}"))?;
        if entry
            .file_type()
            .map_err(|error| format!("Could not inspect directory entry: {error}"))?
            .is_dir()
        {
            directories.push(entry.path().display().to_string());
        }
    }
    directories.sort();
    let truncated = directories.len() > 200;
    directories.truncate(200);
    Ok(json!({"path":path,"directories":directories,"truncated":truncated}))
}

fn view_image(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let requested = args["path"].as_str().ok_or("path is required")?.trim();
    let (path, root) = safe_path(context, requested, true)?;
    let metadata = fs::metadata(&path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            format!("Image file not found: {}", path.display())
        }
        std::io::ErrorKind::PermissionDenied => {
            format!(
                "Image file is inaccessible: {} (permission denied)",
                path.display()
            )
        }
        _ => format!("Could not inspect image file {}: {error}", path.display()),
    })?;
    if !metadata.is_file() {
        return Err(format!("Image path is not a file: {}", path.display()));
    }
    if metadata.len() == 0 {
        return Err(format!(
            "Image file is empty or corrupt: {}",
            path.display()
        ));
    }
    if metadata.len() > MAX_IMAGE_INPUT_BYTES {
        return Err(format!(
            "Image file exceeds the 20 MiB input limit: {}",
            path.display()
        ));
    }
    let bytes = fs::read(&path).map_err(|error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            format!(
                "Image file is inaccessible: {} (permission denied)",
                path.display()
            )
        }
        std::io::ErrorKind::NotFound => {
            format!("Image file not found: {}", path.display())
        }
        _ => format!("Could not read image file {}: {error}", path.display()),
    })?;
    let format = image::guess_format(&bytes).map_err(|_| {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            format!("Image file is corrupt or invalid: {}", path.display())
        } else {
            format!(
                "Unsupported image format for {}; supported formats are PNG, JPEG, and WebP",
                path.display()
            )
        }
    })?;
    if !matches!(
        format,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
    ) {
        return Err(format!(
            "Unsupported image format for {}; supported formats are PNG, JPEG, and WebP",
            path.display()
        ));
    }
    let mut result = validated_model_image(&bytes, &format!("Image file {}", path.display()))?;
    result["path"] = json!(path.strip_prefix(root).unwrap_or(&path));
    result["size_bytes"] = json!(metadata.len());
    Ok(result)
}

/// Validate encoded image bytes once, then package them for the provider's existing
/// multimodal tool-result path. Screen capture backends intentionally return encoded
/// bytes so future desktop implementations can share this boundary.
fn validated_model_image(bytes: &[u8], source: &str) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err(format!("{source} is empty or corrupt"));
    }
    if bytes.len() as u64 > MAX_IMAGE_INPUT_BYTES {
        return Err(format!("{source} exceeds the 20 MiB image input limit"));
    }
    let format = image::guess_format(bytes)
        .map_err(|error| format!("{source} is corrupt or not a recognized image: {error}"))?;
    let (format_name, mime_type) = match format {
        image::ImageFormat::Png => ("png", "image/png"),
        image::ImageFormat::Jpeg => ("jpeg", "image/jpeg"),
        image::ImageFormat::WebP => ("webp", "image/webp"),
        _ => {
            return Err(format!(
                "{source} uses an unsupported format; supported formats are PNG, JPEG, and WebP"
            ));
        }
    };
    let dimensions = image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|error| format!("{source} is corrupt or invalid: {error}"))?;
    let pixels = u64::from(dimensions.0) * u64::from(dimensions.1);
    if pixels == 0 || pixels > MAX_IMAGE_INPUT_PIXELS {
        return Err(format!(
            "{source} dimensions exceed RECA's 67-megapixel safety limit ({}×{})",
            dimensions.0, dimensions.1
        ));
    }
    let decoded = image::load_from_memory_with_format(bytes, format)
        .map_err(|error| format!("{source} is corrupt or invalid: {error}"))?;
    if decoded.dimensions() != dimensions {
        return Err(format!(
            "{source} dimensions changed while decoding; the image may be corrupt"
        ));
    }
    let mut result = json!({
        "format": format_name,
        "mime_type": mime_type,
        "dimensions": {"width": dimensions.0, "height": dimensions.1},
        "width": dimensions.0,
        "height": dimensions.1,
        "size_bytes": bytes.len()
    });
    result[MODEL_IMAGE_INPUT_KEY] = json!({
        "data_url": format!("data:{mime_type};base64,{}", BASE64.encode(bytes))
    });
    Ok(result)
}

fn read_file(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let (path, root) = safe_path(
        context,
        args["path"].as_str().ok_or("path is required")?,
        false,
    )?;
    let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Path is not a file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("File exceeds {} KiB limit", MAX_FILE_BYTES / 1024));
    }
    let text = fs::read_to_string(&path).map_err(|_| "File is not valid UTF-8 text".to_string())?;
    let start = args["start_line"].as_u64().unwrap_or(1).max(1) as usize;
    let count = args["line_count"].as_u64().unwrap_or(500).min(1000) as usize;
    let lines = text
        .lines()
        .skip(start - 1)
        .take(count)
        .enumerate()
        .map(|(i, line)| format!("{}: {}", start + i, line))
        .collect::<Vec<_>>();
    Ok(
        json!({"path":path.strip_prefix(root).unwrap_or(&path),"content":lines.join("\n"),"truncated":text.lines().count()>start-1+count}),
    )
}
fn list_directory(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let (path, root) = safe_path(context, args["path"].as_str().unwrap_or("."), false)?;
    let depth = args["depth"].as_u64().unwrap_or(2).clamp(1, 5) as usize;
    let entries = WalkDir::new(&path)
        .min_depth(1)
        .max_depth(depth)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| e.file_name() != ".git")
        .filter_map(Result::ok)
        .take(500)
        .map(|e| {
            let suffix = if e.file_type().is_dir() { "/" } else { "" };
            format!(
                "{}{}",
                e.path().strip_prefix(&root).unwrap_or(e.path()).display(),
                suffix
            )
        })
        .collect::<Vec<_>>();
    let truncated = entries.len() == 500;
    Ok(json!({"entries":entries,"truncated":truncated}))
}
fn find_files(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let query = args["query"]
        .as_str()
        .ok_or("query is required")?
        .to_lowercase();
    let terms = query.split_whitespace().collect::<Vec<_>>();
    if terms.is_empty() {
        return Err("query cannot be empty".into());
    }
    let (path, root) = safe_path(context, args["path"].as_str().unwrap_or("."), false)?;
    let max = args["max_results"]
        .as_u64()
        .unwrap_or(50)
        .min(MAX_RESULTS as u64) as usize;
    let mut matches = WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| entry.file_name() != ".git" && entry.file_name() != "target")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| {
            let relative = entry
                .path()
                .strip_prefix(&root)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .into_owned();
            let lower = relative.to_lowercase();
            let score = terms.iter().filter(|term| lower.contains(**term)).count();
            (score > 0).then_some((score, relative))
        })
        .collect::<Vec<_>>();
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
    let truncated = matches.len() > max;
    matches.truncate(max);
    Ok(
        json!({"paths":matches.into_iter().map(|(_, path)| path).collect::<Vec<_>>(),"truncated":truncated}),
    )
}
fn search_files(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let query = args["query"].as_str().ok_or("query is required")?;
    if query.is_empty() {
        return Err("query cannot be empty".into());
    }
    let (path, root) = safe_path(context, args["path"].as_str().unwrap_or("."), false)?;
    let max = args["max_results"]
        .as_u64()
        .unwrap_or(50)
        .min(MAX_RESULTS as u64) as usize;
    let matcher = args["glob"]
        .as_str()
        .map(|g| {
            Glob::new(g)
                .map(|g| g.compile_matcher())
                .map_err(|e| format!("Invalid glob: {e}"))
        })
        .transpose()?;
    let needle = query.to_lowercase();
    let mut results = vec![];
    for entry in WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.file_name() != ".git" && e.file_name() != "target")
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
    {
        let relative = entry.path().strip_prefix(&root).unwrap_or(entry.path());
        if matcher.as_ref().is_some_and(|m| !m.is_match(relative)) {
            continue;
        }
        if entry
            .metadata()
            .ok()
            .is_none_or(|m| m.len() > MAX_FILE_BYTES)
        {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        for (line_no, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(&needle) {
                results.push(json!({"path":relative,"line":line_no+1,"text":line}));
                if results.len() >= max {
                    return Ok(json!({"results":results,"truncated":true}));
                }
            }
        }
    }
    Ok(json!({"results":results,"truncated":false}))
}

fn text_argument<'a>(args: &'a Value, name: &str) -> Result<&'a str, String> {
    args[name]
        .as_str()
        .ok_or_else(|| format!("{name} is required"))
}
fn create_file(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let requested = text_argument(args, "path")?;
    let content = text_argument(args, "content")?;
    let (path, root) = safe_path(context, requested, true)?;
    if path.exists() {
        return Err("File already exists".into());
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    use std::io::Write;
    options
        .open(&path)
        .and_then(|mut file| file.write_all(content.as_bytes()))
        .map_err(|e| format!("Could not create file: {e}"))?;
    Ok(json!({
        "path":path.strip_prefix(root).unwrap_or(&path),
        "created":true,
        "bytes":content.len(),
        "added":line_count(content),
        "removed":0
    }))
}
fn write_file(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let requested = text_argument(args, "path")?;
    let content = text_argument(args, "content")?;
    let (path, root) = safe_path(context, requested, true)?;
    if path.is_dir() {
        return Err("Path is a directory".into());
    }
    let created = !path.exists();
    let previous = fs::read_to_string(&path).unwrap_or_default();
    let (added, removed) = changed_line_counts(&previous, content);
    fs::write(&path, content).map_err(|e| format!("Could not write file: {e}"))?;
    Ok(json!({
        "path":path.strip_prefix(root).unwrap_or(&path),
        "created":created,
        "bytes":content.len(),
        "added":added,
        "removed":removed
    }))
}
fn edit_file(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let requested = text_argument(args, "path")?;
    let old = text_argument(args, "old_text")?;
    let new = text_argument(args, "new_text")?;
    if old.is_empty() {
        return Err("old_text cannot be empty".into());
    }
    let (path, root) = safe_path(context, requested, false)?;
    let content =
        fs::read_to_string(&path).map_err(|_| "File is not valid UTF-8 text".to_string())?;
    let occurrences = content.matches(old).count();
    if occurrences != 1 {
        return Err(format!(
            "old_text must match exactly once; found {occurrences} matches"
        ));
    }
    let updated = content.replacen(old, new, 1);
    fs::write(&path, &updated).map_err(|e| format!("Could not edit file: {e}"))?;
    Ok(json!({
        "path":path.strip_prefix(root).unwrap_or(&path),
        "modified":true,
        "bytes":updated.len(),
        "added":line_count(new),
        "removed":line_count(old)
    }))
}

fn line_count(content: &str) -> u64 {
    if content.is_empty() {
        0
    } else {
        content.lines().count() as u64
    }
}

fn changed_line_counts(previous: &str, next: &str) -> (u64, u64) {
    let previous = previous.lines().collect::<Vec<_>>();
    let next = next.lines().collect::<Vec<_>>();
    let prefix = previous
        .iter()
        .zip(&next)
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = previous[prefix..]
        .iter()
        .rev()
        .zip(next[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    (
        next.len().saturating_sub(prefix + suffix) as u64,
        previous.len().saturating_sub(prefix + suffix) as u64,
    )
}
fn create_directory(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let requested = text_argument(args, "path")?;
    let (path, root) = safe_path(context, requested, true)?;
    let created = !path.exists();
    if path.exists() && !path.is_dir() {
        return Err("Path exists and is not a directory".into());
    }
    fs::create_dir_all(&path).map_err(|e| format!("Could not create directory: {e}"))?;
    Ok(json!({"path":path.strip_prefix(root).unwrap_or(&path),"created":created}))
}

pub struct WritePreview {
    pub action: String,
    pub path: String,
    pub operation: String,
    pub preview: String,
}
pub fn preview_filesystem_write(
    name: &str,
    arguments: &str,
    context: &ToolContext,
) -> Result<WritePreview, String> {
    let args: Value =
        serde_json::from_str(arguments).map_err(|e| format!("Invalid arguments: {e}"))?;
    let requested = if matches!(name, "generate_music" | "generate_image") {
        text_argument(&args, "output_path")?
    } else {
        text_argument(&args, "path")?
    };
    let (path, root) = safe_path(context, requested, true)?;
    let existed = path.exists();
    let relative = path
        .strip_prefix(root)
        .unwrap_or(&path)
        .display()
        .to_string();
    let preview = match name {
        "generate_music" => format!(
            "Validated MIDI composition: {} melodic track(s), {} drum event(s), rendered with FluidSynth{}.",
            args["tracks"].as_array().map_or(0, Vec::len),
            args["drums"].as_array().map_or(0, Vec::len),
            if requested.to_ascii_lowercase().ends_with(".wav")
                || requested.to_ascii_lowercase().ends_with(".wave")
            {
                ""
            } else {
                " and converted with FFmpeg"
            }
        ),
        "generate_image" => format!(
            "Generate a validated {} image with {}{}{}.",
            args["format"].as_str().unwrap_or("PNG"),
            context.image_model,
            match (args["width"].as_u64(), args["height"].as_u64()) {
                (Some(width), Some(height)) => format!(" at {width}×{height}"),
                _ => String::new(),
            },
            if args["reference_images"]
                .as_array()
                .is_some_and(|references| !references.is_empty())
            {
                " using workspace reference images"
            } else {
                ""
            }
        ),
        "create_directory" => "Directory and missing parent directories will be created.".into(),
        "create_file" | "write_file" => {
            let new = text_argument(&args, "content")?;
            let old = if existed {
                fs::read_to_string(&path).unwrap_or_else(|_| "<non-text content>".into())
            } else {
                String::new()
            };
            diff_preview(&old, new)
        }
        "edit_file" => diff_preview(
            text_argument(&args, "old_text")?,
            text_argument(&args, "new_text")?,
        ),
        _ => return Err("Not a filesystem write tool".into()),
    };
    Ok(WritePreview {
        action: display_call(name, arguments),
        path: relative,
        operation: if existed {
            "modify".into()
        } else {
            "create".into()
        },
        preview,
    })
}
fn diff_preview(old: &str, new: &str) -> String {
    let mut result = String::new();
    for line in old.lines().take(20) {
        result.push_str(&format!("- {line}\n"));
    }
    for line in new.lines().take(20) {
        result.push_str(&format!("+ {line}\n"));
    }
    if old.lines().count() > 20 || new.lines().count() > 20 {
        result.push_str("… preview truncated");
    }
    if result.is_empty() {
        "(empty content)".into()
    } else {
        result
    }
}
fn web_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent("RECA/0.1 (+https://github.com/reca)")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.stop()
            } else if public_url(attempt.url()).is_ok() {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|e| format!("Could not create web client: {e}"))
}
fn public_url(url: &reqwest::Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only HTTP and HTTPS URLs are supported".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URLs containing credentials are not supported".into());
    }
    let host = url.host_str().ok_or("URL has no host")?;
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err("Local network URLs are not available to web tools".into());
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        let private = match ip {
            IpAddr::V4(ip) => {
                ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()
            }
            IpAddr::V6(ip) => {
                ip.is_loopback()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
                    || ip.is_unspecified()
            }
        };
        if private {
            return Err("Local network URLs are not available to web tools".into());
        }
    }
    Ok(())
}
fn response_text(
    response: reqwest::blocking::Response,
) -> Result<(String, String, String), String> {
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Website returned {status}"));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_WEB_BYTES)
    {
        return Err("Web page exceeds the 1 MiB limit".into());
    }
    let final_url = response.url().to_string();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !(content_type.contains("text/")
        || content_type.contains("html")
        || content_type.contains("json")
        || content_type.is_empty())
    {
        return Err(format!("Unsupported web content type: {content_type}"));
    }
    let mut bytes = Vec::new();
    response
        .take(MAX_WEB_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read page: {e}"))?;
    if bytes.len() as u64 > MAX_WEB_BYTES {
        return Err("Web page exceeds the 1 MiB limit".into());
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    Ok((body, final_url, content_type))
}
fn clean_text(value: impl Iterator<Item = String>) -> String {
    let text = value
        .flat_map(|part| {
            part.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join(" ");
    text.chars().take(MAX_WEB_CHARS).collect()
}
fn web_search(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let raw = args["query"].as_str().ok_or("query is required")?.trim();
    if raw.is_empty() {
        return Err("query cannot be empty".into());
    }
    let query = clean_search_query(raw);
    let max = args["max_results"]
        .as_u64()
        .map_or(context.search_config.max_results, |v| v as usize)
        .clamp(1, context.search_config.max_results.clamp(1, 10));
    let mut results = Vec::new();
    let mut rejected = 0;
    for attempt in alternate_queries(&query, context.search_config.max_retry_queries) {
        let candidates = search_backend(context.search_config.backend, &attempt, max * 3)?;
        let count = candidates.len();
        let mut ranked = rank_results(
            &query,
            candidates,
            context.search_config.relevance_threshold,
        );
        rejected += count.saturating_sub(ranked.len());
        results.append(&mut ranked);
        deduplicate_results(&mut results);
        if results.len() >= max {
            break;
        }
    }
    results.truncate(max);
    crate::debug_log::write(format!(
        "web_search raw_query={raw:?} cleaned_query={query:?} rejected={rejected} accepted={}",
        results.len()
    ));
    let quality = if results.is_empty() {
        "no_relevant_results"
    } else {
        "ok"
    };
    Ok(
        json!({"raw_query":raw,"query":query,"results":results,"provider":context.search_config.backend.label(),"quality":quality,"rejected":rejected}),
    )
}

fn search_backend(backend: SearchBackend, query: &str, max: usize) -> Result<Vec<Value>, String> {
    match backend {
        SearchBackend::Bing => search_bing(query, max),
    }
}
fn search_bing(query: &str, max: usize) -> Result<Vec<Value>, String> {
    let response = web_client()?
        .get("https://www.bing.com/search")
        .query(&[("q", query), ("count", &max.to_string())])
        .send()
        .map_err(|e| format!("Web search failed: {e}"))?;
    let (body, _, _) = response_text(response)?;
    let results = parse_bing_results(&body, max)?;
    Ok(results)
}

fn search_terms(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "a",
        "an",
        "and",
        "are",
        "can",
        "could",
        "do",
        "find",
        "for",
        "happening",
        "hey",
        "i",
        "is",
        "it",
        "lately",
        "me",
        "of",
        "on",
        "please",
        "search",
        "show",
        "tell",
        "the",
        "to",
        "what",
        "whats",
        "with",
        "would",
        "you",
    ];
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '+' | '#' | '-'))
        .map(str::to_lowercase)
        .filter(|s| s.len() > 1 && !STOP.contains(&s.as_str()))
        .collect()
}
fn clean_search_query(raw: &str) -> String {
    let wants_fresh = raw.split(|c: char| !c.is_alphanumeric()).any(|word| {
        matches!(
            word.to_lowercase().as_str(),
            "latest" | "lately" | "recent" | "recently" | "current" | "today"
        )
    });
    let mut quotes = Vec::new();
    let mut plain = String::new();
    let mut quoted = String::new();
    let mut inside = false;
    for c in raw.chars() {
        if c == '"' {
            if inside && !quoted.trim().is_empty() {
                quotes.push(format!("\"{}\"", quoted.trim()));
                quoted.clear();
            }
            inside = !inside;
        } else if inside {
            quoted.push(c);
        } else {
            plain.push(c);
        }
    }
    let mut terms = search_terms(&plain);
    terms.dedup();
    quotes.extend(terms);
    if wants_fresh
        && !quotes
            .iter()
            .any(|term| term.eq_ignore_ascii_case("latest"))
    {
        quotes.push("latest".into());
    }
    quotes.join(" ")
}
fn alternate_queries(query: &str, retries: usize) -> Vec<String> {
    let mut out = vec![query.to_owned()];
    if retries > 0 && !query.to_lowercase().contains("latest") {
        out.push(format!("{query} latest"));
    }
    if retries > 1 {
        let short = search_terms(query)
            .into_iter()
            .take(5)
            .collect::<Vec<_>>()
            .join(" ");
        if !short.is_empty() && !out.contains(&short) {
            out.push(short);
        }
    }
    out.truncate(retries.min(2) + 1);
    out
}
fn rank_results(query: &str, candidates: Vec<Value>, threshold: f64) -> Vec<Value> {
    let terms = search_terms(query);
    let phrase = query.trim_matches('"').to_lowercase();
    let mut scored = Vec::new();
    for mut value in candidates {
        let title = value["title"].as_str().unwrap_or("").to_lowercase();
        let snippet = value["snippet"].as_str().unwrap_or("").to_lowercase();
        let url = value["url"].as_str().unwrap_or("").to_lowercase();
        let th = terms.iter().filter(|t| title.contains(t.as_str())).count();
        let sh = terms
            .iter()
            .filter(|t| snippet.contains(t.as_str()))
            .count();
        if th + sh == 0 {
            continue;
        }
        let mut score = th as f64 * 2.5 + sh as f64;
        if phrase.split_whitespace().count() > 1 && title.contains(&phrase) {
            score += 5.0
        }
        if [
            ".gov/",
            ".edu/",
            "github.com/",
            "docs.",
            "developer.",
            "openai.com/",
        ]
        .iter()
        .any(|d| url.contains(d))
        {
            score += 1.5
        }
        if query.to_lowercase().contains("latest")
            && (snippet.contains("2026") || snippet.contains("2025"))
        {
            score += 1.0
        }
        if score >= threshold {
            value["relevance_score"] = json!(score);
            scored.push((score, value));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, v)| v).collect()
}
fn deduplicate_results(results: &mut Vec<Value>) {
    let mut urls = std::collections::HashSet::new();
    let mut titles = std::collections::HashSet::new();
    let mut domains = std::collections::HashMap::new();
    results.retain(|v| {
        let url = v["url"]
            .as_str()
            .unwrap_or("")
            .trim_end_matches('/')
            .to_lowercase();
        let title = v["title"].as_str().unwrap_or("").to_lowercase();
        let domain = reqwest::Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        let count = domains.entry(domain).or_insert(0usize);
        let keep = urls.insert(url) && titles.insert(title) && *count < 2;
        if keep {
            *count += 1
        }
        keep
    })
}

fn parse_bing_results(body: &str, max: usize) -> Result<Vec<Value>, String> {
    let document = scraper::Html::parse_document(body);
    let result_selector = scraper::Selector::parse("li.b_algo").map_err(|e| e.to_string())?;
    let title_selector = scraper::Selector::parse("h2 a").map_err(|e| e.to_string())?;
    let snippet_selector = scraper::Selector::parse(".b_caption p").map_err(|e| e.to_string())?;
    let mut results = Vec::new();
    for result in document.select(&result_selector).take(max) {
        let Some(link) = result.select(&title_selector).next() else {
            continue;
        };
        let title = clean_text(link.text().map(str::to_owned));
        let url = link.value().attr("href").unwrap_or("").to_owned();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            continue;
        }
        let snippet = result
            .select(&snippet_selector)
            .next()
            .map(|s| clean_text(s.text().map(str::to_owned)))
            .unwrap_or_default();
        results.push(json!({"title":title,"url":url,"snippet":snippet}));
    }
    Ok(results)
}
fn fetch_url(args: &Value, context: &ToolContext) -> Result<Value, String> {
    let raw = args["url"].as_str().ok_or("url is required")?;
    type WebCache = std::collections::HashMap<String, (std::time::Instant, Value)>;
    static CACHE: std::sync::OnceLock<std::sync::Mutex<WebCache>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if context.web_cache_ttl_secs > 0
        && let Some((stored, value)) = cache.lock().map_err(|_| "Web cache unavailable")?.get(raw)
        && stored.elapsed() < Duration::from_secs(context.web_cache_ttl_secs)
    {
        let mut value = value.clone();
        value["cache_hit"] = Value::Bool(true);
        return Ok(value);
    }
    let url = reqwest::Url::parse(raw).map_err(|e| format!("Invalid URL: {e}"))?;
    public_url(&url)?;
    let response = web_client()?
        .get(url)
        .send()
        .map_err(|e| format!("Fetch failed: {e}"))?;
    let (body, final_url, content_type) = response_text(response)?;
    let is_html = content_type.contains("html")
        || body.trim_start().starts_with("<!DOCTYPE html")
        || body.trim_start().starts_with("<html");
    let (title, text) = if is_html {
        let document = scraper::Html::parse_document(&body);
        let title_selector = scraper::Selector::parse("title").map_err(|e| e.to_string())?;
        let body_selector = scraper::Selector::parse("body").map_err(|e| e.to_string())?;
        (
            document
                .select(&title_selector)
                .next()
                .map(|e| clean_text(e.text().map(str::to_owned)))
                .unwrap_or_default(),
            document
                .select(&body_selector)
                .next()
                .map(|e| clean_text(e.text().map(str::to_owned)))
                .unwrap_or_default(),
        )
    } else {
        (String::new(), clean_text(std::iter::once(body)))
    };
    let truncated = text.chars().count() >= MAX_WEB_CHARS;
    let value = json!({"url":final_url,"title":title,"content":text,"truncated":truncated,"cache_hit":false});
    if context.web_cache_ttl_secs > 0 {
        cache
            .lock()
            .map_err(|_| "Web cache unavailable")?
            .insert(raw.to_owned(), (std::time::Instant::now(), value.clone()));
    }
    Ok(value)
}
fn get_time(args: &Value) -> Result<Value, String> {
    let local = Local::now();
    let utc = Utc::now();
    let zone = args["timezone"]
        .as_str()
        .map(|z| {
            z.parse::<Tz>()
                .map_err(|_| format!("Unknown IANA timezone: {z}"))
        })
        .transpose()?;
    Ok(
        json!({"local":local.to_rfc3339(),"utc":utc.to_rfc3339(),"requested":zone.map(|z|utc.with_timezone(&z).to_rfc3339())}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_tool_is_always_available_but_workspace_output_is_permission_gated() {
        assert!(is_media_generation_tool("generate_music"));
        assert!(is_media_generation_tool("generate_audio"));
        assert!(is_media_generation_tool("generate_image"));
        assert!(is_media_generation_tool("generate_video"));
        assert!(!is_media_generation_tool("web_search"));
        let chat = definitions(
            MemoryAccess::None,
            FilesystemAccess::None,
            false,
            false,
            false,
        );
        let chat_audio = chat
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| {
                tool.pointer("/function/name").and_then(Value::as_str) == Some("generate_music")
            })
            .unwrap();
        assert!(
            chat_audio
                .pointer("/function/parameters/properties/output_path")
                .is_none()
        );
        let work = definitions(
            MemoryAccess::None,
            FilesystemAccess::Medium,
            false,
            false,
            true,
        );
        let work_audio = work
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| {
                tool.pointer("/function/name").and_then(Value::as_str) == Some("generate_music")
            })
            .unwrap();
        assert!(
            work_audio
                .pointer("/function/parameters/properties/output_path")
                .is_some()
        );
        assert!(!is_filesystem_write_call(
            "generate_music",
            r#"{"tempo_bpm":120,"tracks":[]}"#
        ));
        assert!(is_filesystem_write_call(
            "generate_music",
            r#"{"tempo_bpm":120,"tracks":[],"output_path":"tone.wav"}"#
        ));
        assert!(is_filesystem_write_call(
            "generate_image",
            r#"{"prompt":"cat","output_path":"cat.png"}"#
        ));
    }

    fn image_capabilities() -> ImageModelCapabilities {
        ImageModelCapabilities {
            input_modalities: ["text".to_owned(), "image".to_owned()]
                .into_iter()
                .collect(),
            supported_parameters: json!({
                "aspect_ratio":{"type":"enum","values":["1:1","4:3","3:4"]},
                "resolution":{"type":"enum","values":["1K","2K"]},
                "output_format":{"type":"enum","values":["png","jpeg","webp"]},
                "background":{"type":"enum","values":["opaque","transparent"]},
                "input_references":{"type":"boolean"}
            })
            .as_object()
            .unwrap()
            .clone(),
        }
    }

    fn work_image_context() -> ToolContext {
        ToolContext {
            workspace_roots: vec![std::env::current_dir().unwrap()],
            filesystem_access: FilesystemAccess::Medium,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::None,
            source_chat_id: String::new(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: true,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: Some("test-key".into()),
            image_model: "example/image-model".into(),
            image_capabilities: Some(image_capabilities()),
            computer_session: None,
        }
    }

    fn transparent_image_source() -> Vec<u8> {
        let pixels = image::RgbaImage::from_fn(3, 2, |x, y| {
            if x == 0 || y == 0 {
                image::Rgba([20, 40, 60, 0])
            } else {
                image::Rgba([200, 100, 50, 255])
            }
        });
        encode_generated_image(&image::DynamicImage::ImageRgba8(pixels), "png", true).unwrap()
    }

    #[test]
    fn image_tool_uses_fetched_capabilities_and_mode_permissions() {
        let capabilities = image_capabilities();
        let chat = definitions_with_image(
            MemoryAccess::None,
            FilesystemAccess::None,
            false,
            false,
            false,
            "example/image-model",
            Some(&capabilities),
            true,
            ComputerAccess::None,
        );
        let chat_image = chat
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| {
                tool.pointer("/function/name").and_then(Value::as_str) == Some("generate_image")
            })
            .unwrap();
        assert_eq!(
            chat_image
                .pointer("/function/parameters/properties/aspect_ratio/enum")
                .unwrap(),
            &json!(["1:1", "4:3"])
        );
        assert_eq!(
            chat_image
                .pointer("/function/parameters/properties/size/enum")
                .unwrap(),
            &json!(["1K", "2K"])
        );
        assert!(
            chat_image
                .pointer("/function/parameters/properties/output_path")
                .is_none()
        );

        let low_work = definitions_with_image(
            MemoryAccess::None,
            FilesystemAccess::Low,
            false,
            false,
            true,
            "example/image-model",
            Some(&capabilities),
            true,
            ComputerAccess::None,
        );
        assert!(!low_work.as_array().unwrap().iter().any(|tool| {
            tool.pointer("/function/name").and_then(Value::as_str) == Some("generate_image")
        }));
        let work = definitions_with_image(
            MemoryAccess::None,
            FilesystemAccess::Medium,
            false,
            false,
            true,
            "example/image-model",
            Some(&capabilities),
            true,
            ComputerAccess::None,
        );
        let work_image = work
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| {
                tool.pointer("/function/name").and_then(Value::as_str) == Some("generate_image")
            })
            .unwrap();
        for property in [
            "output_path",
            "width",
            "height",
            "format",
            "transparency",
            "exact_dimensions",
            "pixel_art",
            "reference_images",
        ] {
            assert!(
                work_image
                    .pointer(&format!("/function/parameters/properties/{property}"))
                    .is_some(),
                "missing {property}"
            );
        }
    }

    #[test]
    fn computer_tools_follow_permission_and_vision_capability() {
        let names = |access, vision| {
            definitions_with_image(
                MemoryAccess::None,
                FilesystemAccess::Low,
                false,
                false,
                true,
                "",
                None,
                vision,
                access,
            )
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool.pointer("/function/name")?.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
        };

        assert!(
            !names(ComputerAccess::None, true)
                .iter()
                .any(|name| name.starts_with("computer_"))
        );
        let view = names(ComputerAccess::View, true);
        assert!(view.contains(&"computer_list_windows".to_owned()));
        assert!(view.contains(&"computer_screenshot".to_owned()));
        assert!(view.contains(&"computer_wait".to_owned()));
        assert!(!view.contains(&"computer_focus_window".to_owned()));
        let text_only_view = names(ComputerAccess::View, false);
        assert!(text_only_view.contains(&"computer_list_windows".to_owned()));
        assert!(!text_only_view.contains(&"computer_screenshot".to_owned()));
        let interact = names(ComputerAccess::Interact, true);
        for expected in [
            "computer_launch",
            "computer_focus_window",
            "computer_set_fullscreen",
            "computer_pointer",
            "computer_type",
            "computer_keys",
            "computer_close_window",
        ] {
            assert!(
                interact.contains(&expected.to_owned()),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn screen_image_validation_uses_the_multimodal_handoff() {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            3,
            image::Rgba([10, 20, 30, 255]),
        ));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        let mut result = validated_model_image(cursor.get_ref(), "Computer screenshot").unwrap();
        assert_eq!(result["format"], "png");
        assert_eq!(result["dimensions"], json!({"width":4,"height":3}));
        let input = take_model_image_input(&mut result).expect("real model image input");
        assert!(input.data_url.starts_with("data:image/png;base64,"));
        assert!(result.get(MODEL_IMAGE_INPUT_KEY).is_none());
    }

    #[test]
    fn interaction_execution_requires_interact_permission() {
        let mut context = image_view_context(std::env::current_dir().unwrap());
        context.computer_access = ComputerAccess::View;
        let error = execute(
            "computer_focus_window",
            r#"{"window_id":"0xabc"}"#,
            &context,
        )
        .unwrap_err();
        assert!(error.contains("requires Computer Access: Interact"));
        context.computer_access = ComputerAccess::None;
        let error = execute("computer_list_windows", "{}", &context).unwrap_err();
        assert!(error.contains("permission is None"));
    }

    #[test]
    fn provider_dimension_selection_comes_from_capability_values() {
        assert_eq!(
            nearest_image_size(&["1024x1024".into(), "1536x1024".into()], 1600, 900),
            Some("1536x1024".into())
        );
        assert_eq!(
            nearest_resolution(&["512".into(), "1K".into(), "4K".into()], 1900),
            Some("1K".into())
        );
        assert_eq!(
            nearest_aspect_ratio(&["1:1".into(), "4:3".into(), "16:9".into()], 1.7),
            Some("16:9".into())
        );
    }

    #[test]
    fn transparent_work_request_sets_background_and_alpha_capable_format() {
        let capabilities = image_capabilities();
        let context = work_image_context();
        let spec: ImageGenerationSpec = serde_json::from_value(json!({
            "prompt":"sprite",
            "output_path":"transparent-request.png",
            "transparency":true
        }))
        .unwrap();
        let mut request = json!({});

        prepare_work_image_request(&spec, &context, &capabilities, &mut request).unwrap();

        assert_eq!(request["background"], "transparent");
        assert_eq!(request["output_format"], "png");
        assert_eq!(
            request.pointer("/provider/require_parameters"),
            Some(&json!(true))
        );

        let mut unsupported = capabilities.clone();
        unsupported.supported_parameters.remove("background");
        let error = prepare_work_image_request(&spec, &context, &unsupported, &mut json!({}))
            .expect_err("unsupported transparency must be reported to the model");
        assert!(error.contains("does not support transparent backgrounds"));
    }

    #[test]
    fn transparent_request_uses_provider_alpha_format_or_returns_clear_error() {
        let mut webp_only = image_capabilities();
        webp_only.supported_parameters["output_format"] =
            json!({"type":"enum","values":["jpeg","webp"]});
        let mut request = json!({});
        apply_transparent_output_format(&webp_only, "png", &mut request).unwrap();
        assert_eq!(request["output_format"], "webp");

        let mut jpeg_only = image_capabilities();
        jpeg_only.supported_parameters["output_format"] = json!({"type":"enum","values":["jpeg"]});
        let error = apply_transparent_output_format(&jpeg_only, "png", &mut json!({}))
            .expect_err("JPEG-only providers cannot return transparency");
        assert!(error.contains("alpha-capable PNG or WebP"));

        let mut implicit_format = image_capabilities();
        implicit_format.supported_parameters.remove("output_format");
        let mut request = json!({});
        apply_transparent_output_format(&implicit_format, "png", &mut request).unwrap();
        assert!(request.get("output_format").is_none());
    }

    #[test]
    fn transparent_png_survives_base64_decode_resize_conversion_and_save() {
        let source = transparent_image_source();
        let data_url = format!("data:image/png;base64,{}", BASE64.encode(source));
        let encoded = data_url.rsplit_once(',').unwrap().1;
        let decoded = BASE64.decode(encoded).unwrap();

        let finalized =
            finalize_generated_image(&decoded, "png", Some((7, 5)), true, false, true).unwrap();
        assert_eq!((finalized.width, finalized.height), (7, 5));
        let image = image::load_from_memory(&finalized.bytes).unwrap();
        assert!(image_contains_transparency(&image));

        let directory = std::env::temp_dir().join(format!("reca-alpha-{}", Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        let path = directory.join("sprite.png");
        write_generated_image(&path, &finalized.bytes, Uuid::new_v4(), true).unwrap();
        let saved = image::open(&path).unwrap();
        assert!(image_contains_transparency(&saved));
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn transparent_webp_conversion_preserves_alpha() {
        let finalized = finalize_generated_image(
            &transparent_image_source(),
            "webp",
            Some((6, 4)),
            true,
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            image::guess_format(&finalized.bytes).unwrap(),
            image::ImageFormat::WebP
        );
        assert!(image_contains_transparency(
            &image::load_from_memory(&finalized.bytes).unwrap()
        ));
    }

    #[test]
    fn transparent_generation_rejects_opaque_provider_output() {
        let opaque = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([1, 2, 3]),
        ));
        let encoded = encode_generated_image(&opaque, "png", false).unwrap();
        let error = finalize_generated_image(&encoded, "png", None, false, false, true)
            .err()
            .expect("opaque provider output must fail");
        assert!(error.contains("provider returned an opaque image"));
        assert!(
            encode_generated_image(&opaque, "jpeg", true)
                .unwrap_err()
                .contains("cannot preserve")
        );
    }

    #[test]
    fn structured_composition_encodes_valid_multitrack_midi() {
        let spec: MusicSpec = serde_json::from_value(json!({
            "tempo_bpm": 112,
            "time_signature": {"numerator": 4, "denominator": 4},
            "tempo_changes": [{"beat": 2, "bpm": 126}],
            "tracks": [{
                "name": "Piano",
                "instrument": 0,
                "notes": [{"pitch": 72, "start_beat": 0, "duration_beats": 1, "velocity": 110}],
                "chords": [{"pitches": [60, 64, 67], "start_beat": 1, "duration_beats": 2, "velocity": 88}]
            }],
            "drums": [{"pitch": 36, "start_beat": 0, "velocity": 120}]
        }))
        .unwrap();
        let midi = build_midi(&spec).unwrap();
        assert!(midi.bytes.starts_with(b"MThd"));
        assert_eq!(midi.melodic_tracks, 1);
        assert_eq!(midi.notes, 5);
        assert_eq!(midi.duration_beats, 3.0);
        assert_eq!(
            midi.bytes
                .windows(4)
                .filter(|bytes| *bytes == b"MTrk")
                .count(),
            3
        );
    }

    #[test]
    fn invalid_midi_is_rejected_before_rendering() {
        let spec: MusicSpec = serde_json::from_value(json!({
            "tempo_bpm": 120,
            "tracks": [{
                "instrument": 0,
                "notes": [{"pitch": 60, "start_beat": 0, "duration_beats": 0, "velocity": 100}]
            }]
        }))
        .unwrap();
        let error = build_midi(&spec).err().expect("zero duration must fail");
        assert!(error.contains("duration_beats"));
    }

    #[test]
    fn midi_variable_lengths_use_standard_encoding() {
        let encoded = |value| {
            let mut bytes = Vec::new();
            write_variable_length(value, &mut bytes);
            bytes
        };
        assert_eq!(encoded(0), vec![0x00]);
        assert_eq!(encoded(127), vec![0x7f]);
        assert_eq!(encoded(128), vec![0x81, 0x00]);
        assert_eq!(encoded(16_383), vec![0xff, 0x7f]);
        assert_eq!(encoded(16_384), vec![0x81, 0x80, 0x00]);
    }

    #[test]
    fn time_tool_returns_utc() {
        assert!(get_time(&json!({})).unwrap()["utc"].is_string())
    }
    #[test]
    fn traversal_is_rejected() {
        let context = ToolContext {
            workspace_roots: vec![std::env::current_dir().unwrap()],
            filesystem_access: FilesystemAccess::High,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::None,
            source_chat_id: String::new(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: false,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: None,
            image_model: String::new(),
            image_capabilities: None,
            computer_session: None,
        };
        assert!(safe_path(&context, "../outside", true).is_err());
        assert!(safe_path(&context, "/", false).is_err())
    }
    #[test]
    fn memory_tools_follow_access_level() {
        let names = |level| {
            definitions(level, FilesystemAccess::None, true, false, false)
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| {
                    v.pointer("/function/name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        };
        assert!(
            !names(MemoryAccess::None)
                .iter()
                .any(|n| n == "memory_search")
        );
        assert_eq!(
            names(MemoryAccess::Low)
                .iter()
                .filter(|n| n.starts_with("memory_"))
                .count(),
            2
        );
        assert_eq!(
            names(MemoryAccess::Medium)
                .iter()
                .filter(|n| n.starts_with("memory_"))
                .count(),
            5
        );
        let public = names(MemoryAccess::None);
        assert!(public.iter().any(|name| name == "web_search"));
        assert!(public.iter().any(|name| name == "fetch_url"));
        let disabled = definitions(
            MemoryAccess::None,
            FilesystemAccess::None,
            false,
            false,
            false,
        );
        assert!(!disabled.as_array().unwrap().iter().any(|tool| {
            tool.pointer("/function/name").and_then(Value::as_str) == Some("web_search")
        }));
        assert!(
            definitions(
                MemoryAccess::None,
                FilesystemAccess::None,
                false,
                true,
                false
            )
            .as_array()
            .unwrap()
            .iter()
            .any(
                |tool| tool.pointer("/function/name").and_then(Value::as_str)
                    == Some("set_conversation_title")
            )
        );
    }
    #[test]
    fn recall_tools_follow_access_level() {
        let names = |level| {
            definitions(level, FilesystemAccess::None, true, false, false)
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| {
                    v.pointer("/function/name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        };
        assert!(
            !names(MemoryAccess::None)
                .iter()
                .any(|n| n.starts_with("conversation_"))
        );
        for level in [MemoryAccess::Low, MemoryAccess::Medium, MemoryAccess::High] {
            let names = names(level);
            for tool in [
                "conversation_search",
                "conversation_overview",
                "conversation_search_messages",
                "conversation_read_range",
            ] {
                assert!(names.iter().any(|n| n == tool));
            }
        }
    }
    #[test]
    fn recall_execution_requires_memory_access() {
        let context = ToolContext {
            workspace_roots: vec![std::env::current_dir().unwrap()],
            filesystem_access: FilesystemAccess::None,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::None,
            source_chat_id: String::new(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: false,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: None,
            image_model: String::new(),
            image_capabilities: None,
            computer_session: None,
        };
        let error = execute("conversation_search", r#"{"query":"anything"}"#, &context)
            .err()
            .expect("conversation_search must fail without memory access");
        assert!(error.contains("Unknown tool"));
    }
    #[test]
    fn memory_tools_require_an_active_preset() {
        let context = ToolContext {
            workspace_roots: vec![std::env::current_dir().unwrap()],
            filesystem_access: FilesystemAccess::None,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::High,
            source_chat_id: String::new(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: false,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: None,
            image_model: String::new(),
            image_capabilities: None,
            computer_session: None,
        };
        let error = execute(
            "memory_search",
            r#"{"query":"private preference"}"#,
            &context,
        )
        .unwrap_err();
        assert!(error.contains("active preset"));
    }
    #[test]
    fn filesystem_definitions_follow_access_level() {
        let names = |level| {
            definitions(MemoryAccess::None, level, false, false, true)
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|tool| {
                    tool.pointer("/function/name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        };
        assert!(
            !names(FilesystemAccess::None)
                .iter()
                .any(|name| name == "read_file")
        );
        assert!(
            names(FilesystemAccess::Low)
                .iter()
                .any(|name| name == "read_file")
        );
        assert!(
            names(FilesystemAccess::Low)
                .iter()
                .any(|name| name == "view_image")
        );
        assert!(
            !names(FilesystemAccess::Low)
                .iter()
                .any(|name| name == "write_file")
        );
        assert!(
            names(FilesystemAccess::Medium)
                .iter()
                .any(|name| name == "create_file")
        );
        assert!(
            names(FilesystemAccess::High)
                .iter()
                .any(|name| name == "create_directory")
        );

        let text_only = definitions_with_image(
            MemoryAccess::None,
            FilesystemAccess::High,
            false,
            false,
            true,
            "",
            None,
            false,
            ComputerAccess::None,
        );
        assert!(!text_only.as_array().unwrap().iter().any(|tool| {
            tool.pointer("/function/name").and_then(Value::as_str) == Some("view_image")
        }));
    }

    fn image_view_context(root: PathBuf) -> ToolContext {
        ToolContext {
            workspace_roots: vec![root],
            filesystem_access: FilesystemAccess::Low,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::None,
            source_chat_id: "test".into(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: true,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: None,
            image_model: String::new(),
            image_capabilities: None,
            computer_session: None,
        }
    }

    fn write_test_image(path: &Path, format: image::ImageFormat) {
        let pixels = [
            255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 32, 64, 96, 8, 16, 24,
        ];
        image::save_buffer_with_format(path, &pixels, 3, 2, image::ColorType::Rgb8, format)
            .unwrap();
    }

    #[test]
    fn view_image_validates_supported_formats_and_returns_model_input() {
        let root = std::env::temp_dir().join(format!("reca-view-image-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let context = image_view_context(root.clone());
        for (name, format, expected, mime) in [
            ("fixture.png", image::ImageFormat::Png, "png", "image/png"),
            (
                "fixture.jpg",
                image::ImageFormat::Jpeg,
                "jpeg",
                "image/jpeg",
            ),
            (
                "fixture.webp",
                image::ImageFormat::WebP,
                "webp",
                "image/webp",
            ),
        ] {
            write_test_image(&root.join(name), format);
            let mut output =
                execute("view_image", &json!({"path":name}).to_string(), &context).unwrap();
            assert_eq!(output["path"], name);
            assert_eq!(output["format"], expected);
            assert_eq!(output["mime_type"], mime);
            assert_eq!(output["dimensions"], json!({"width":3,"height":2}));
            assert!(output["size_bytes"].as_u64().unwrap() > 0);
            let input = take_model_image_input(&mut output).unwrap();
            assert!(input.data_url.starts_with(&format!("data:{mime};base64,")));
            assert!(output.get(MODEL_IMAGE_INPUT_KEY).is_none());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn view_image_reports_missing_unsupported_corrupt_and_escaped_files() {
        let base = std::env::temp_dir().join(format!("reca-view-image-errors-{}", Uuid::new_v4()));
        let root = base.join("workspace");
        fs::create_dir_all(&root).unwrap();
        let context = image_view_context(root.clone());

        let missing = execute("view_image", r#"{"path":"missing.png"}"#, &context).unwrap_err();
        assert!(missing.contains("not found"));

        write_test_image(&root.join("unsupported.gif"), image::ImageFormat::Gif);
        let unsupported =
            execute("view_image", r#"{"path":"unsupported.gif"}"#, &context).unwrap_err();
        assert!(unsupported.contains("Unsupported image format"));

        fs::write(root.join("broken.png"), b"\x89PNG\r\n\x1a\ninvalid").unwrap();
        let corrupt = execute("view_image", r#"{"path":"broken.png"}"#, &context).unwrap_err();
        assert!(corrupt.contains("corrupt or invalid"));

        let outside = base.join("outside.png");
        write_test_image(&outside, image::ImageFormat::Png);
        let escaped =
            execute("view_image", &json!({"path":outside}).to_string(), &context).unwrap_err();
        assert!(escaped.contains("outside the allowed workspace"));

        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn view_image_reports_inaccessible_files() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("reca-view-image-denied-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("private.png");
        write_test_image(&path, image::ImageFormat::Png);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let result = execute(
            "view_image",
            r#"{"path":"private.png"}"#,
            &image_view_context(root.clone()),
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(result.unwrap_err().contains("inaccessible"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn read_only_filesystem_exposes_ranked_filename_discovery() {
        let available = definitions(
            MemoryAccess::None,
            FilesystemAccess::Low,
            false,
            false,
            true,
        );
        assert!(available.as_array().unwrap().iter().any(|tool| {
            tool.pointer("/function/name").and_then(Value::as_str) == Some("find_files")
        }));
    }

    #[test]
    fn run_command_is_exposed_only_in_work_mode() {
        let names = |work_mode| {
            definitions(
                MemoryAccess::None,
                FilesystemAccess::None,
                false,
                false,
                work_mode,
            )
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool.pointer("/function/name")?.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
        };
        assert!(!names(false).iter().any(|name| name == "run_command"));
        assert!(names(true).iter().any(|name| name == "run_command"));
        for task_tool in ["task_create", "task_update", "task_remove", "task_list"] {
            assert!(!names(false).iter().any(|name| name == task_tool));
            assert!(names(true).iter().any(|name| name == task_tool));
        }
    }

    #[test]
    fn chat_can_propose_work_but_cannot_access_the_filesystem() {
        let names = |work_mode| {
            definitions(
                MemoryAccess::None,
                FilesystemAccess::High,
                false,
                false,
                work_mode,
            )
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool.pointer("/function/name")?.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
        };
        let chat = names(false);
        assert!(chat.contains(&"propose_work_mode".to_owned()));
        assert!(chat.contains(&"browse_directories".to_owned()));
        assert!(!chat.contains(&"read_file".to_owned()));
        assert!(!chat.contains(&"write_file".to_owned()));

        let work = names(true);
        assert!(!work.contains(&"propose_work_mode".to_owned()));
        assert!(!work.contains(&"browse_directories".to_owned()));
        assert!(work.contains(&"read_file".to_owned()));
        assert!(work.contains(&"write_file".to_owned()));
    }

    #[test]
    fn run_command_rejects_cwd_outside_workspace_and_returns_structured_output() {
        let root = std::env::temp_dir().join(format!("reca-command-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let context = ToolContext {
            workspace_roots: vec![root.clone()],
            filesystem_access: FilesystemAccess::None,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::None,
            source_chat_id: "test".into(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: true,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: None,
            image_model: String::new(),
            image_capabilities: None,
            computer_session: None,
        };
        let escaped = execute("run_command", r#"{"command":"pwd","cwd":".."}"#, &context);
        assert!(escaped.unwrap_err().contains("traversal"));
        let output = execute(
            "run_command",
            r#"{"command":"printf hello; printf problem >&2","timeout":5}"#,
            &context,
        )
        .unwrap();
        assert_eq!(output["stdout"], "hello");
        assert_eq!(output["stderr"], "problem");
        assert_eq!(output["exit_code"], 0);
        assert_eq!(output["success"], true);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn privilege_escalation_is_detected_for_reconfirmation() {
        assert!(command_uses_privilege_escalation(
            r#"{"command":"sudo cargo test"}"#
        ));
        assert!(command_uses_privilege_escalation(
            r#"{"command":"echo ok && doas make install"}"#
        ));
        assert!(!command_uses_privilege_escalation(
            r#"{"command":"cargo test"}"#
        ));
    }
    #[test]
    fn existing_symlink_cannot_escape_workspace() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let base = std::env::temp_dir().join(format!("reca-path-test-{}", std::process::id()));
            let root = base.join("root");
            let outside = base.join("outside");
            fs::create_dir_all(&root).unwrap();
            fs::create_dir_all(&outside).unwrap();
            symlink(&outside, root.join("escape")).unwrap();
            let context = ToolContext {
                workspace_roots: vec![root],
                filesystem_access: FilesystemAccess::High,
                computer_access: ComputerAccess::None,
                memory_access: MemoryAccess::None,
                source_chat_id: String::new(),
                preset_id: None,
                max_recall_results: 8,
                work_mode: false,
                web_cache_ttl_secs: 300,
                search_config: SearchConfig::default(),
                image_api_key: None,
                image_model: String::new(),
                image_capabilities: None,
                computer_session: None,
            };
            assert!(safe_path(&context, "escape/new.txt", true).is_err());
            fs::remove_dir_all(base).unwrap();
        }
    }
    #[test]
    fn write_execution_is_denied_below_medium() {
        let context = ToolContext {
            workspace_roots: vec![std::env::current_dir().unwrap()],
            filesystem_access: FilesystemAccess::Low,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::None,
            source_chat_id: String::new(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: false,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: None,
            image_model: String::new(),
            image_capabilities: None,
            computer_session: None,
        };
        assert!(
            execute(
                "write_file",
                r#"{"path":"not-created","content":"no"}"#,
                &context
            )
            .is_err()
        );
    }
    #[test]
    fn filesystem_execution_is_denied_outside_work_mode() {
        let context = ToolContext {
            workspace_roots: vec![std::env::current_dir().unwrap()],
            filesystem_access: FilesystemAccess::High,
            computer_access: ComputerAccess::None,
            memory_access: MemoryAccess::None,
            source_chat_id: String::new(),
            preset_id: None,
            max_recall_results: 8,
            work_mode: false,
            web_cache_ttl_secs: 300,
            search_config: SearchConfig::default(),
            image_api_key: None,
            image_model: String::new(),
            image_capabilities: None,
            computer_session: None,
        };
        assert!(execute("read_file", r#"{"path":"Cargo.toml"}"#, &context).is_err());
        assert!(execute("write_file", r#"{"path":"x","content":"y"}"#, &context).is_err());
        let root = execute("browse_directories", r#"{"path":"/"}"#, &context).unwrap();
        assert_eq!(root["path"], "/");
        assert!(
            root["directories"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
        );
    }
    #[test]
    fn web_tools_reject_local_addresses() {
        assert!(public_url(&reqwest::Url::parse("http://127.0.0.1/private").unwrap()).is_err());
        assert!(public_url(&reqwest::Url::parse("http://[::1]/private").unwrap()).is_err());
        assert!(public_url(&reqwest::Url::parse("https://example.com/").unwrap()).is_ok());
    }
    #[test]
    fn parses_bing_results_and_respects_the_limit() {
        let html = r#"<ol id="b_results">
          <li class="b_algo"><h2><a href="https://example.com/cats">Cats</a></h2><div class="b_caption"><p>Cat information.</p></div></li>
          <li class="b_algo"><h2><a href="https://example.org/kittens">Kittens</a></h2><div class="b_caption"><p>Kitten information.</p></div></li>
        </ol>"#;
        let results = parse_bing_results(html, 1).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["title"], "Cats");
        assert_eq!(results[0]["url"], "https://example.com/cats");
        assert_eq!(results[0]["snippet"], "Cat information.");
    }
    #[test]
    fn cleans_conversational_search_without_losing_names() {
        assert_eq!(
            clean_search_query("hey can you find what's happening with GPT Astra lately?"),
            "gpt astra latest"
        );
        assert_eq!(
            clean_search_query("please find \"Rust 2024\" cargo 1.85"),
            "\"Rust 2024\" cargo 1.85"
        );
    }
    #[test]
    fn relevance_filter_rejects_lexically_unrelated_results() {
        let input = vec![
            json!({"title":"Local laundromat","url":"https://laundry.test","snippet":"Clean clothing"}),
            json!({"title":"GPT Astra release notes","url":"https://openai.com/astra","snippet":"Latest GPT Astra update in 2026"}),
        ];
        let ranked = rank_results("gpt astra latest", input, 2.0);
        assert_eq!(ranked.len(), 1);
        assert!(ranked[0]["title"].as_str().unwrap().contains("Astra"));
    }
    #[test]
    fn relevance_filter_deduplicates_urls_and_titles() {
        let mut input = vec![
            json!({"title":"Rust news","url":"https://example.com/a"}),
            json!({"title":"Rust news","url":"https://example.org/b"}),
        ];
        deduplicate_results(&mut input);
        assert_eq!(input.len(), 1);
    }
    #[test]
    fn line_changes_ignore_unchanged_prefixes_and_suffixes() {
        assert_eq!(changed_line_counts("a\nb\nc", "a\nx\ny\nc"), (2, 1));
        assert_eq!(changed_line_counts("", "a\nb"), (2, 0));
        assert_eq!(changed_line_counts("a\nb", "a\nb"), (0, 0));
    }
}
