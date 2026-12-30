export type InferenceBackend = "metal" | "cuda" | "vulkan" | "npu" | "cpu_neon";
export type OsFamily = "macos" | "linux" | "android";
export type CpuArch = "arm64" | "x86_64";
export type PlatformTarget =
  | "macos"
  | "linux_x86_64"
  | "linux_arm64"
  | "android";

export type NodeLifecycleState =
  | "ACTIVE_USER"
  | "IDLE_ELIGIBLE"
  | "MODEL_WARM"
  | "COMPUTING"
  | "YIELDING";

export type IdleSharePreset =
  | "plugged_in_only"
  | "always_when_idle"
  | "paused";

export type YieldReason =
  | "user_input"
  | "screen_on"
  | "game_started"
  | "unplugged"
  | "thermal_spike"
  | "memory_pressure"
  | "manual_pause"
  | "outside_schedule";

export interface YieldEvent {
  task_id: string;
  lease_id: string;
  worker_node_id: string;
  reason: YieldReason;
  generated_tokens: number;
  partial_output?: string | null;
  abort_latency_ms: number;
  occurred_at: string;
}

export interface HostActivitySnapshot {
  user_idle_secs: number;
  screen_interactive: boolean;
  active_game_detected: boolean;
  active_game_label?: string | null;
  memory_pressure: boolean;
  free_mem_mb?: number | null;
  power: PowerTelemetry;
}

export interface IdleRuntimeStatus {
  state: NodeLifecycleState;
  snapshot: HostActivitySnapshot;
  policy: IdlePolicyConfig;
  idle_eligible_now: boolean;
  blocking_reason: YieldReason | null;
  active_lease_id: string | null;
  last_yield_event: YieldEvent | null;
  thermal_cooldown_remaining_secs?: number;
  thermal_throttled?: boolean;
  throttle_target_tok_per_sec?: number | null;
}

export interface AndroidForegroundServiceState {
  bridge_connected: boolean;
  service_running: boolean;
  notification_visible: boolean;
  wake_lock_held: boolean;
  wifi_lock_held: boolean;
  multicast_lock_held: boolean;
  ignoring_battery_optimizations: boolean;
  notifications_permission_granted: boolean;
  screen_interactive: boolean;
  screen_off_since_epoch_ms: number | null;
  on_ac_charging: boolean;
  battery_pct: number;
  battery_temp_c: number;
  os_thermal_status: number;
  free_mem_mb: number;
  memory_pressure: boolean;
  jni_llama_backend?: string | null;
  updated_at_epoch_ms: number;
}

export interface TriggerYieldResponse {
  yielded: YieldEvent | null;
  idle: IdleRuntimeStatus;
}

export type RuntimeConnectionMode = "integrated_daemon";

export interface ResolvedLlamaBinary {
  path: string;
  is_managed: boolean;
  recommended_backend: InferenceBackend;
}

export interface HardwareProfile {
  os: OsFamily;
  arch: CpuArch;
  platform: PlatformTarget;
  cpu_brand: string;
  cpu_cores: number;
  gpu_name: string;
  total_ram_mb: number;
  usable_mem_mb: number;
  discrete_vram_mb: number | null;
  recommended_backend: InferenceBackend;
  recommended_tier: "small" | "medium" | "large";
}

export type SupervisorState = "stopped" | "starting" | "ready" | "error";

export interface SupervisorStatus {
  state: SupervisorState;
  loaded_model_id: string | null;
  loaded_model_name: string | null;
  endpoint: string | null;
  pid: number | null;
  backend: InferenceBackend;
  context_length: number | null;
  last_tok_per_sec: number | null;
  last_error: string | null;
  supports_vision?: boolean;
  supports_audio?: boolean;
  thinking_levels?: ThinkingLevel[] | null;
  effective_launch_command?: string | null;
}

export interface ElectedConductorView {
  node_id: string;
  display_name: string;
  loaded_model: string | null;
  total_score: number;
  is_local: boolean;
}

export interface StorageCategory {
  id: string;
  label: string;
  path: string;
  bytes: number;
  file_count: number;
}

export interface StorageBreakdown {
  total_bytes: number;
  data_dir: string;
  config_dir: string;
  db_path: string;
  sqlite_journal_mode: string;
  categories: StorageCategory[];
}

export interface FoundationStatus {
  connection_mode: RuntimeConnectionMode;
  daemon_pid: number | null;
  daemon_uptime_secs: number | null;
  daemon_port: number;
  autostart_enabled: boolean;
  node_id: string;
  display_name: string;
  os: OsFamily;
  arch: CpuArch;
  platform: PlatformTarget;
  lifecycle_state: NodeLifecycleState;
  share_enabled: boolean;
  share_preset: IdleSharePreset;
  idle: IdleRuntimeStatus;
  sqlite_journal_mode: string;
  db_path: string;
  mesh_fingerprint: string;
  mesh_port: number;
  secret_backend: string;
  hardware: HardwareProfile;
  supervisor: SupervisorStatus;
  llama_server: ResolvedLlamaBinary | null;
  paired_peers_count: number;
  online_peers_count: number;
  elected_conductor: ElectedConductorView | null;
  goals_count: number;
  code_exec_enabled: boolean;
  workspaces_count: number;
  active_delegations: ActiveDelegationView[];
  android_runtime?: AndroidForegroundServiceState | null;
}

export interface PairingPreview {
  pin_code: string;
  qr_uri: string;
  qr_svg: string;
  host_endpoint: string;
  mesh_fingerprint: string;
  expires_at: string;
}

export type NodeCapability = "inference" | "code_exec" | "lan_model_cache";
export type ThermalStatus = "nominal" | "fair" | "serious" | "critical";

export interface PowerTelemetry {
  on_ac: boolean;
  battery_pct: number;
  thermal: ThermalStatus;
  battery_temp_c?: number | null;
  silicon_temp_c?: number | null;
  gpu_temp_c?: number | null;
}

export interface ComputeTelemetry {
  share_enabled: boolean;
  loaded_model: string | null;
  param_billions: number;
  context_length: number;
  bench_tok_per_sec: number;
  free_mem_mb: number;
  supports_vision?: boolean;
  supports_audio?: boolean;
  thinking_levels?: ThinkingLevel[] | null;
  effective_launch_command?: string | null;
}

export interface CapabilityManifest {
  node_id: string;
  display_name: string;
  os: OsFamily;
  arch: CpuArch;
  state: NodeLifecycleState;
  power: PowerTelemetry;
  compute: ComputeTelemetry;
  capabilities: NodeCapability[];
}

export type KeepModelWarmMode = "on" | "powered" | "off";

export interface IdlePolicyConfig {
  share_enabled: boolean;
  idle_delay_secs: number;
  require_ac_power: boolean;
  min_battery_pct_when_unplugged: number;
  max_battery_temp_celsius: number;
  max_silicon_temp_celsius?: number;
  max_gpu_temp_celsius?: number;
  game_guard: boolean;
  screen_guard?: boolean;
  keep_model_warm: KeepModelWarmMode;
  share_while_active?: boolean;
  paused_until_epoch_secs?: number | null;
  schedule_enabled?: boolean;
  schedule_start_hour?: number;
  schedule_end_hour?: number;
  schedule_days?: number[];
  max_tok_per_sec?: number | null;
}

export interface LanCachedModelBlob {
  sha256: string;
  model_id: string;
  display_name: string;
  size_bytes: number;
  quantization: string;
  param_billions: number;
}

export interface FleetLocalNodeView {
  manifest: CapabilityManifest;
  platform: PlatformTarget;
  idle_policy: IdlePolicyConfig;
  idle_status: IdleRuntimeStatus;
  share_preset: IdleSharePreset;
  mesh_port: number;
  mesh_bind_addr: string;
  primary_lan_endpoint: string;
  mesh_fingerprint: string;
  secret_backend: string;
  is_ca_issuer: boolean;
  static_peers: string[];
  cached_models: LanCachedModelBlob[];
}

export type PeerSyncScope = "compute_only" | "compute_and_workspaces";

export interface PairedPeerStatusView {
  node_id: string;
  display_name: string;
  endpoint: string | null;
  cert_sha256: string;
  online: boolean;
  latency_ms: number | null;
  platform: PlatformTarget;
  is_ca_issuer: boolean;
  manifest: CapabilityManifest | null;
  cached_models: LanCachedModelBlob[];
  shared_external_providers?: SharedExternalProvider[];
  sync_scope: PeerSyncScope;
  remote_sync_scope: PeerSyncScope;
  last_seen_at: string;
}

export interface MdnsTxtRecord {
  node_id: string;
  protocol_version: string;
  mesh_fingerprint: string;
}

export interface DiscoveredPeer {
  txt: MdnsTxtRecord;
  addresses: string[];
  paired: boolean;
}

export interface FleetOverviewSnapshot {
  local_node: FleetLocalNodeView;
  elected_conductor: ElectedConductorView | null;
  paired_peers: PairedPeerStatusView[];
  discovered_unpaired: DiscoveredPeer[];
  recent_yield_events?: YieldEvent[];
}

export type JoinMeshRequest =
  | { method: "qr_uri"; qr_uri: string; sync_scope?: PeerSyncScope }
  | {
      method: "endpoint_pin";
      endpoint: string;
      pin_code: string;
      expected_mesh_fingerprint?: string | null;
      sync_scope?: PeerSyncScope;
    };

export type HardwareFitBadge = "fast" | "balanced" | "too_large";

export interface ModelShardSpec {
  filename: string;
  size_bytes: number;
  sha256: string;
  download_url: string;
}

export interface ModelCatalogEntry {
  model_id: string;
  display_name: string;
  quantization: string;
  param_billions: number;
  size_bytes: number;
  sha256: string;
  recommended_context: number;
  download_url: string;
  resident_size_bytes?: number | null;
  primary_filename?: string | null;
  extra_shards?: ModelShardSpec[];
  mmproj?: ModelShardSpec | null;
  supports_vision?: boolean;
  supports_audio?: boolean;
  thinking_levels?: ThinkingLevel[] | null;
  effective_launch_command?: string | null;
}

export interface CatalogModelView {
  entry: ModelCatalogEntry;
  fit_badge: HardwareFitBadge;
  is_installed: boolean;
  lan_peers: string[];
  effective_context?: number | null;
}

export type CustomModelFormat = "gguf" | "lite_rt";

export interface CustomCatalogEntry {
  id: string;
  display_name: string;
  format: CustomModelFormat;
  source_url?: string | null;
  sha256: string;
  size_bytes: number;
  quantization: string;
  param_billions: number;
  recommended_context: number;
  added_by_node_id: string;
  added_by_node_name: string;
  updated_at: string;
  deleted_at?: string | null;
}

export interface CustomCatalogModelView {
  entry: CustomCatalogEntry;
  fit_badge: HardwareFitBadge;
  is_installed: boolean;
  is_compatible: boolean;
  lan_peers: string[];
}

export interface InstalledModel {
  model_id: string;
  display_name: string;
  file_path: string;
  size_bytes: number;
  sha256: string;
  quantization: string;
  param_billions: number;
  recommended_context: number;
  source_url: string | null;
  bench_tok_per_sec: number | null;
  mmproj_path?: string | null;
  supports_vision?: boolean;
  supports_audio?: boolean;
  thinking_levels?: ThinkingLevel[] | null;
  installed_at: string;
}

export type DownloadState =
  | "resolving_metadata"
  | "downloading"
  | "verifying_sha256"
  | "completed"
  | "failed"
  | "cancelled";

export interface DownloadProgress {
  model_id: string;
  display_name: string;
  state: DownloadState;
  bytes_downloaded: number;
  total_bytes: number | null;
  speed_bps: number;
  expected_sha256: string | null;
  source_peer: string | null;
  error: string | null;
  updated_at: string;
}

export type KvCacheQuant = "balanced" | "compact";

export type GpuOffloadMode =
  | { mode: "auto" }
  | { mode: "cpu_only" }
  | { mode: "custom"; layers: number };

export type FlashAttentionMode = "auto" | "on" | "off";

export type SpeculativeDecodingMode = "auto" | "off";

export type AndroidAcceleratorPreference = "auto" | "gpu" | "cpu";

export type LlamaServerSource =
  | { mode: "bundled" }
  | { mode: "system_preferred"; explicit_path: string | null }
  | { mode: "symphony_managed"; version_tag: string };

export interface InferenceEngineConfig {
  gpu_offload: GpuOffloadMode;
  cpu_threads: number | null;
  flash_attention: FlashAttentionMode;
  speculative_decoding: SpeculativeDecodingMode;
  extra_args: string[];
  android_accelerator: AndroidAcceleratorPreference;
}

export interface ModelInferenceOverride {
  no_mmproj_offload?: boolean | null;
  speculative_decoding?: SpeculativeDecodingMode | null;
}

export interface ModelsInventorySnapshot {
  hardware: HardwareProfile;
  catalog: CatalogModelView[];
  custom_catalog: CustomCatalogModelView[];
  installed: InstalledModel[];
  downloads: DownloadProgress[];
  supervisor: SupervisorStatus;
  llama_server: ResolvedLlamaBinary | null;
  context_length_override?: number | null;
  model_context_overrides?: Record<string, number>;
  model_effective_contexts?: Record<string, number>;
  kv_cache_quant?: KvCacheQuant;
  inference_engine?: InferenceEngineConfig;
  llama_server_source?: LlamaServerSource;
  model_inference_overrides?: Record<string, ModelInferenceOverride>;
}

export interface CustomModelDownloadRequest {
  url: string;
  display_name?: string | null;
  expected_sha256?: string | null;
  quantization?: string | null;
  param_billions?: number | null;
  recommended_context?: number | null;
  mmproj_url?: string | null;
}

export type AttachmentKind = "text" | "image" | "audio";

export interface ChatAttachment {
  id: string;
  filename: string;
  mime_type: string;
  kind: AttachmentKind;
  size_bytes: number;
  sha256: string;
  text_preview?: string | null;
}

export interface ChatAttachmentInput {
  filename: string;
  mime_type: string;
  kind?: AttachmentKind;
  text_content?: string | null;
  data_base64?: string | null;
}

export interface PendingAttachment {
  localId: string;
  kind: AttachmentKind;
  filename: string;
  mimeType: string;
  sizeBytes: number;
  previewDataUrl?: string | null;
  input: ChatAttachmentInput;
}

export interface ChatSession {
  id: string;
  workspace_id: string | null;
  title: string;
  prompt: string;
  status: string;
  worktree_path?: string | null;
  created_at: string;
  updated_at: string;
  last_read_at?: string | null;
  is_unread?: boolean;
  last_mode?: string | null;
  last_model_id?: string | null;
  last_thinking_level?: string | null;
  last_target_node_id?: string | null;
}

export interface AgentMessage {
  id: string;
  goal_id: string;
  task_id: string | null;
  sender_role: "user" | "conductor" | "worker" | "system";
  sender_node_id: string | null;
  content: string;
  attachments?: ChatAttachment[];
  created_at: string;
}

export interface ChatTurnResponse {
  goal_id: string;
  user_message: AgentMessage;
  assistant_message: AgentMessage;
  tokens_generated: number;
  tok_per_sec: number;
  model_id: string;
  routed_node_id?: string | null;
  routed_display_name?: string | null;
}

export interface ChatDeltaEventPayload {
  goal_id: string;
  delta: string;
}

export interface ChatTitleUpdatedEventPayload {
  goal_id: string;
  title: string;
}

export type ChatStateEventPayload =
  | {
      kind: "turn_started";
      goal_id: string;
      origin_node_id: string;
    }
  | {
      kind: "turn_finished";
      goal_id: string;
      error?: string | null;
    }
  | {
      kind: "bundle_synced";
      goal_id: string;
    }
  | {
      kind: "read_state_updated";
      goal_id: string;
      last_read_at: string;
    };

export type MeshLiveChatEvent =
  | ChatStateEventPayload
  | ({ kind: "title_updated" } & ChatTitleUpdatedEventPayload)
  | ({ kind: "delta" } & ChatDeltaEventPayload)
  | ChatToolEventPayload;

export interface ActiveChatStreamSnapshot {
  goal_id: string;
  origin_node_id: string;
  started_at: string;
  events: MeshLiveChatEvent[];
}

export interface SubagentProgressUpdate {
  call_id: string;
  subagent_index: number;
  total_subagents: number;
  title: string;
  allow_writes?: boolean;
  status: "queued" | "running" | "tool_call" | "yielded" | "completed" | "failed" | string;
  worker_display_name?: string | null;
  model_id?: string | null;
  tok_per_sec?: number | null;
  duration_ms?: number | null;
  tool_name?: string | null;
  tool_detail?: string | null;
  handoff_note?: string | null;
  output_preview?: string | null;
  turn?: number | null;
  max_turns?: number | null;
  tokens_generated?: number | null;
}

export interface LiveSubagentToolEntry {
  tool_name: string;
  detail: string;
}

export interface LiveSubagentState {
  index: number;
  title: string;
  allow_writes: boolean;
  status: "queued" | "running" | "yielded" | "completed" | "failed";
  worker_display_name: string | null;
  model_id: string | null;
  tok_per_sec: number | null;
  duration_ms: number | null;
  current_tool: string | null;
  handoff_note: string | null;
  tools: LiveSubagentToolEntry[];
  output_preview: string;
}

export interface SessionContextTool {
  name: string;
  category: string;
  read_only: boolean;
}

export interface SessionContextSkill {
  name: string;
  scope: string;
  auto_loaded: boolean;
}

export interface SessionContextSnapshot {
  mode: string;
  tools: SessionContextTool[];
  skills: SessionContextSkill[];
}

export type ChatToolEventPayload =
  | {
      kind: "session_context_loaded";
      goal_id: string;
      snapshot: SessionContextSnapshot;
    }
  | {
      kind: "skill_loaded";
      goal_id: string;
      skill_name: string;
      scope: string;
    }
  | {
      kind: "tool_start";
      goal_id: string;
      turn: number;
      call_id: string;
      tool_name: string;
      arguments: Record<string, unknown>;
    }
  | {
      kind: "tool_end";
      goal_id: string;
      turn: number;
      call_id: string;
      tool_name: string;
      success: boolean;
      duration_ms: number;
      output_preview: string;
      modified_files: string[];
    }
  | {
      kind: "tool_backgrounded";
      goal_id: string;
      turn: number;
      call_id: string;
      job_id: string;
      tool_name: string;
    }
  | {
      kind: "background_job_completed";
      goal_id: string;
      job_id: string;
      tool_name: string;
      success: boolean;
      duration_ms: number;
      output_preview: string;
      modified_files: string[];
    }
  | {
      kind: "subagent_progress";
      goal_id: string;
      update: SubagentProgressUpdate;
    };

export interface LiveToolCallItem {
  id: string;
  tool_name: string;
  arguments_json: string;
  output_preview: string;
  status: "running" | "succeeded" | "failed";
  duration_ms: number | null;
  modified_files?: string[];
  is_skill?: boolean;
  job_id?: string;
  subagents?: LiveSubagentState[];
}

export type LiveStreamBlock =
  | { kind: "session_context"; id: string; snapshot: SessionContextSnapshot }
  | { kind: "tools"; id: string; items: LiveToolCallItem[] }
  | { kind: "text"; id: string; content: string };

export interface RegisteredWorkspace {
  id: string;
  name: string;
  root_path: string;
  default_branch: string;
  test_command?: string | null;
  owner_node_id?: string | null;
  owner_display_name?: string | null;
  owner_platform?: PlatformTarget | null;
  created_at: string;
}

export function isAndroidHostedWorkspace(
  ws: Pick<RegisteredWorkspace, "owner_platform" | "root_path"> | null | undefined,
): boolean {
  if (!ws) return false;
  return (
    ws.owner_platform === "android" ||
    ws.root_path.trim().startsWith("content://")
  );
}

export interface QuestionOption {
  label: string;
  description?: string | null;
}

export type QuestionStatus = "pending" | "answered" | "dismissed";

export interface GoalQuestion {
  id: string;
  goal_id: string;
  batch_id: string;
  sort_order: number;
  question: string;
  multi_select: boolean;
  options: QuestionOption[];
  status: QuestionStatus;
  selected_options: string[];
  custom_answer?: string | null;
  created_at: string;
  answered_at?: string | null;
}

export interface GoalQuestionAnswerInput {
  question_id: string;
  selected_options: string[];
  custom_answer?: string | null;
}

export interface ActiveDelegationView {
  goal_id: string;
  goal_title: string;
  task_id: string;
  task_title: string;
  worker_node_id: string;
  worker_display_name: string;
  is_remote_worker: boolean;
  yield_handoffs: number;
  started_at: string;
}

export type SkillScope = "builtin" | "global" | "workspace";
export type ChatAgentMode = "chat" | "plan" | "agent";
export type ThinkingLevel =
  | "auto"
  | "off"
  | "on"
  | "minimal"
  | "low"
  | "medium"
  | "high"
  | "xhigh"
  | "max";

export interface QueuedPrompt {
  id: string;
  text: string;
  composeMode: ChatAgentMode;
  targetNodeId: string;
  thinkingLevel: ThinkingLevel;
  createdAt: number;
}

export interface SkillSummary {
  name: string;
  description: string;
  scope: SkillScope;
  domain: string;
  recommended_tools: string[];
  auto_match: string[];
  enabled: boolean;
}

export interface SkillDocument extends SkillSummary {
  detect_files?: string[];
  min_model_tier?: string | null;
  source_path?: string | null;
  instructions: string;
}

export type ToolCategory =
  | "filesystem"
  | "search"
  | "edit"
  | "command"
  | "git"
  | "web"
  | "skills"
  | "memory"
  | "orchestration"
  | "mcp"
  | "custom";

export type ToolPermission =
  | "read"
  | "write"
  | "execute"
  | "delete"
  | "network"
  | "external";

export interface AgentToolDefinition {
  name: string;
  description: string;
  category: ToolCategory;
  parameters_schema: Record<string, unknown>;
  permissions?: ToolPermission[];
  read_only: boolean;
  requires_code_exec: boolean;
  enabled: boolean;
  mcp_server?: string | null;
  custom_tool_path?: string | null;
}

export interface CustomToolDocument {
  name: string;
  description: string;
  parameters_schema: Record<string, unknown>;
  permissions: ToolPermission[];
  requires_code_exec: boolean;
  enabled: boolean;
  source_path?: string | null;
  source: string;
}

export interface JsToolExecutionResult {
  success: boolean;
  output: unknown;
  output_text: string;
  logs: string[];
  error?: string | null;
  duration_ms: number;
}

export type McpTransport =
  | {
      type: "stdio";
      command: string;
      args?: string[];
      env?: Record<string, string>;
    }
  | {
      type: "http";
      url: string;
      headers?: Record<string, string>;
    };

export interface McpServerConfig {
  name: string;
  transport: McpTransport;
  enabled: boolean;
}

export interface McpServerStatus {
  name: string;
  enabled: boolean;
  connected: boolean;
  tools_count: number;
  last_error: string | null;
}

export interface McpServerView {
  config: McpServerConfig;
  status: McpServerStatus;
}

export interface ToolInvocationRecord {
  id: string;
  goal_id: string;
  task_id: string | null;
  tool_name: string;
  arguments_json: string;
  output_preview: string;
  success: boolean;
  duration_ms: number;
  created_at: string;
}

export interface WorkspaceMemory {
  id: string;
  workspace_id: string;
  key: string;
  content: string;
  tags: string[];
  updated_at: string;
}

export type AutomationSchedule =
  | { kind: "interval"; every_minutes: number; start_at?: string | null }
  | { kind: "daily"; hour: number; minute: number; start_at?: string | null }
  | {
      kind: "weekly";
      weekdays: number[];
      hour: number;
      minute: number;
      start_at?: string | null;
    }
  | {
      kind: "monthly";
      day_of_month: number;
      hour: number;
      minute: number;
      start_at?: string | null;
    }
  | { kind: "cron"; expression: string; start_at?: string | null };

export type AutomationRunStatus =
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled";

export type AutomationTriggerSource = "schedule" | "manual";

export interface Automation {
  id: string;
  name: string;
  prompt: string;
  workspace_id: string | null;
  agent_mode: ChatAgentMode;
  thinking_level: ThinkingLevel;
  model_id: string | null;
  owner_node_id: string;
  target_node_id: string | null;
  schedule: AutomationSchedule;
  enabled: boolean;
  trust_profile?: TrustProfile | null;
  approval_timeout_secs?: number | null;
  next_run_at: string | null;
  last_run_at: string | null;
  last_run_status: AutomationRunStatus | null;
  created_at: string;
  updated_at: string;
  is_running: boolean;
  active_run_id: string | null;
  active_goal_id: string | null;
}

export interface AutomationRun {
  id: string;
  automation_id: string;
  goal_id: string | null;
  trigger: AutomationTriggerSource;
  status: AutomationRunStatus;
  output_preview: string | null;
  error_text: string | null;
  tool_calls_count: number;
  started_at: string;
  ended_at: string | null;
}

export interface UpsertAutomationRequest {
  name: string;
  prompt: string;
  workspace_id?: string | null;
  agent_mode?: ChatAgentMode;
  thinking_level?: ThinkingLevel;
  model_id?: string | null;
  owner_node_id?: string | null;
  target_node_id?: string | null;
  schedule: AutomationSchedule;
  enabled?: boolean;
  trust_profile?: TrustProfile | null;
  approval_timeout_secs?: number | null;
}

export type AutomationEventPayload =
  | { kind: "automation_changed"; automation_id: string }
  | { kind: "automation_deleted"; automation_id: string }
  | {
      kind: "run_started";
      automation_id: string;
      run_id: string;
      goal_id: string | null;
    }
  | {
      kind: "run_finished";
      automation_id: string;
      run_id: string;
      goal_id: string | null;
      status: AutomationRunStatus;
    };

export type ErrorLogLevel = "error" | "warn";

export interface ErrorLogEntry {
  id: string;
  timestamp: string;
  first_timestamp?: string | null;
  level: ErrorLogLevel;
  source: string;
  message: string;
  details?: string | null;
  occurrences?: number;
}

export type ExternalProviderProtocol =
  | "anthropic"
  | "gemini"
  | "open_ai_compatible";

export type ExternalProviderStatus =
  | "untested"
  | "connected"
  | "error"
  | "disabled";

export interface ExternalProviderModel {
  id: string;
  label: string;
  context_length?: number | null;
  enabled: boolean;
  supports_vision?: boolean;
  supports_tools?: boolean;
  supports_reasoning?: boolean;
  thinking_levels?: ThinkingLevel[] | null;
  available?: boolean;
}

export interface SharedExternalProvider {
  id: string;
  name: string;
  protocol: ExternalProviderProtocol;
  latency_ms?: number | null;
  models: ExternalProviderModel[];
}

export interface ExternalProviderConfig {
  id: string;
  name: string;
  preset: string;
  protocol: ExternalProviderProtocol;
  base_url: string;
  key_mask?: string | null;
  has_api_key: boolean;
  enabled: boolean;
  status: ExternalProviderStatus;
  last_error?: string | null;
  latency_ms?: number | null;
  models: ExternalProviderModel[];
  created_at: string;
  updated_at: string;
}

export interface UpsertExternalProviderRequest {
  id?: string | null;
  name: string;
  preset: string;
  protocol: ExternalProviderProtocol;
  base_url: string;
  api_key?: string | null;
  clear_api_key?: boolean;
  enabled: boolean;
  models: ExternalProviderModel[];
}

export interface ExternalProviderTestResult {
  ok: boolean;
  latency_ms: number;
  discovered_models: ExternalProviderModel[];
  error?: string | null;
}

export interface TestExternalProviderResponse {
  result: ExternalProviderTestResult;
  provider?: ExternalProviderConfig | null;
}

export type ExternalProviderRoutingMode = "explicit" | "fallback";

export interface ExternalProviderPolicy {
  routing_mode: ExternalProviderRoutingMode;
  confirm_workspace_files: boolean;
  share_with_lan: boolean;
}

export type PermissionDecision = "allow" | "ask" | "deny";

export type PermissionScopeLevel = "global" | "workspace" | "session" | "once";

export type FileAction =
  | "read"
  | "write"
  | "edit"
  | "delete"
  | "move"
  | "list"
  | "search";

export type GitAction =
  | "status"
  | "diff"
  | "show"
  | "log"
  | "blame"
  | "commit"
  | "push"
  | "create_pr";

export type WebAction = "search" | "fetch";

export type MemoryAction = "recall" | "save" | "delete";

export type OrchestrationAction = "status" | "delegate" | "manage_goal";

export type PermissionMatcher =
  | { kind: "file"; actions: FileAction[]; glob: string }
  | { kind: "command"; program: string; args_prefix: string[] }
  | { kind: "git"; actions: GitAction[]; target_glob?: string | null }
  | { kind: "web"; actions: WebAction[]; domain_glob?: string | null }
  | { kind: "mcp"; server: string; tool_glob: string }
  | { kind: "memory"; actions: MemoryAction[]; scope?: string | null }
  | { kind: "orchestration"; actions: OrchestrationAction[] }
  | { kind: "tool"; name: string };

export type TrustProfile = "strict" | "standard_dev" | "trusted";

export interface TrustProfileState {
  global_profile: TrustProfile;
  workspace_profile?: TrustProfile | null;
  effective_profile: TrustProfile;
}

export interface PermissionRule {
  id: string;
  scope: PermissionScopeLevel;
  workspace_id?: string | null;
  matcher: PermissionMatcher;
  decision: PermissionDecision;
  description?: string | null;
  created_at: string;
  updated_at: string;
}

export interface PermissionRuleInput {
  id?: string | null;
  scope: PermissionScopeLevel;
  workspace_id?: string | null;
  matcher: PermissionMatcher;
  decision: PermissionDecision;
  description?: string | null;
}

export type PermissionApprovalStatus =
  | "pending"
  | "approved_once"
  | "approved_session"
  | "approved_workspace"
  | "denied";

export interface PermissionApproval {
  id: string;
  goal_id: string;
  call_id: string;
  tool_name: string;
  arguments: Record<string, unknown>;
  summary: string;
  reason: string;
  suggested_rule?: PermissionMatcher | null;
  status: PermissionApprovalStatus;
  created_at: string;
  resolved_at?: string | null;
}

export type CheckpointStatus = "active" | "partially_reverted" | "reverted";
export type CheckpointFileStatus = "active" | "reverted";

export interface ChangeCheckpointFile {
  checkpoint_id: string;
  file_path: string;
  additions: number;
  deletions: number;
  status: CheckpointFileStatus;
  reverted_by_sha?: string | null;
}

export interface ChangeCheckpoint {
  id: string;
  workspace_id: string;
  goal_id: string;
  run_id?: string | null;
  turn_message_id?: string | null;
  agent_role: string;
  agent_label: string;
  branch_name: string;
  worktree_path: string;
  commit_sha: string;
  parent_sha?: string | null;
  summary: string;
  status: CheckpointStatus;
  reverted_by_sha?: string | null;
  created_at: string;
  reverted_at?: string | null;
  files: ChangeCheckpointFile[];
}

export type UndoCheckpointScope =
  | { kind: "run"; run_id: string }
  | { kind: "turn"; goal_id: string; turn_message_id: string }
  | { kind: "checkpoint"; checkpoint_id: string }
  | { kind: "file"; checkpoint_id: string; file_path: string };

export interface UndoConflictEntry {
  file_path: string;
  conflicting_commit_sha: string;
  conflicting_checkpoint_id?: string | null;
  conflicting_agent_label?: string | null;
  conflicting_run_id?: string | null;
  conflicting_summary?: string | null;
}

export interface UndoCheckpointResult {
  reverted: boolean;
  revert_commit_sha?: string | null;
  reverted_checkpoint_ids: string[];
  reverted_files: string[];
  conflicts: UndoConflictEntry[];
  message: string;
}

export interface CheckpointDiffResponse {
  checkpoint_id: string;
  file_path: string;
  commit_sha: string;
  diff: string;
}

export interface WebSearchConfigStatus {
  searxng_url?: string | null;
  searxng_from_env: boolean;
  brave_api_key_set: boolean;
  brave_api_key_hint?: string | null;
  brave_from_env: boolean;
  github_token_set: boolean;
  github_token_hint?: string | null;
  github_from_env: boolean;
  stackexchange_key_set: boolean;
  stackexchange_key_hint?: string | null;
  stackexchange_from_env: boolean;
}

export interface WebSearchConfigUpdate {
  searxng_url?: string | null;
  brave_api_key?: string | null;
  github_token?: string | null;
  stackexchange_key?: string | null;
}

export interface NotificationPreferences {
  enabled: boolean;
  approvals_and_questions: boolean;
  agent_turns: boolean;
  automation_runs: boolean;
  automation_failures_only: boolean;
  model_downloads: boolean;
  mesh_and_runtime_alerts: boolean;
}

export type NotificationCategory =
  | "approval"
  | "question"
  | "agent_turn"
  | "automation"
  | "model_download"
  | "mesh_alert";

export type NotificationSeverity = "info" | "success" | "warning" | "error";

export type NotificationResolution =
  | "approved_once"
  | "approved_session"
  | "denied"
  | "answered"
  | "dismissed";

export type NotificationDeepLink =
  | { kind: "goal"; goal_id: string }
  | { kind: "automation"; automation_id: string; run_id?: string | null }
  | { kind: "models"; model_id?: string | null }
  | { kind: "mesh"; peer_node_id?: string | null }
  | { kind: "error_log" }
  | { kind: "inbox" };

export interface NotificationRecord {
  id: string;
  dedupe_key: string;
  category: NotificationCategory;
  severity: NotificationSeverity;
  title: string;
  subtitle?: string | null;
  body: string;
  command_preview?: string | null;
  deep_link: NotificationDeepLink;
  goal_id?: string | null;
  approval_id?: string | null;
  os_tag: string;
  source_node_name?: string | null;
  requires_action: boolean;
  resolution?: NotificationResolution | null;
  created_at: string;
  updated_at: string;
  read_at?: string | null;
  resolved_at?: string | null;
}

export interface NotificationSummary {
  total: number;
  unread: number;
  pending_actions: number;
}

export interface NotificationFocusContext {
  window_focused: boolean;
  active_section: string;
  active_goal_id?: string | null;
  active_automation_id?: string | null;
}

export type OsNotificationPermissionStatus =
  | "granted"
  | "denied"
  | "not_determined"
  | "unsupported_unbundled";

export interface OsNotificationPermissionDto {
  status: OsNotificationPermissionStatus;
  can_request: boolean;
  can_open_settings: boolean;
  note?: string | null;
}

export interface NotificationsUpdatedPayload {
  summary: NotificationSummary;
  latest_toast?: NotificationRecord | null;
}

export interface NotificationNavigatePayload {
  notification_id?: string | null;
  deep_link: NotificationDeepLink;
}
