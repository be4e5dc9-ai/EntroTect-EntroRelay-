import type { HarnessCommand } from './commands';
import type { LanguagePreference } from './language';
import type { AccentColor } from './appearance';
import type { FileReference } from './preview-link';

export const bundledHarnesses = ['deepseek', 'zcode'] as const;
export const agentHarnesses = ['kimi', 'opencode', 'codex'] as const;
export const harnesses = [...bundledHarnesses, ...agentHarnesses] as const;
export type BundledHarness = typeof bundledHarnesses[number];
export type AgentHarness = typeof agentHarnesses[number];
export type Harness = typeof harnesses[number];
export type RunState = 'idle' | 'starting' | 'running' | 'waiting' | 'stopping' | 'syncing' | 'error';
export const activeRunStates = new Set<RunState>(['starting', 'running', 'waiting', 'stopping', 'syncing']);
export const connectionModes = ['login', 'api', 'native-api'] as const;
export type ConnectionMode = typeof connectionModes[number];
export type AuthMode = ConnectionMode | 'native';
export const apiProtocols = ['chat-completions', 'responses', 'messages'] as const;
export type ApiProtocol = typeof apiProtocols[number];
export interface ApiEndpoint { baseUrl: string; model: string; protocol: ApiProtocol; }
export interface SharedApiSettings { application?: ApiEndpoint; standalone?: { source: Harness; model?: string; modelOverride?: string }; }
export interface LaunchConfig { executable: string; args: string[]; home: string; provider: string; model: string; reasoning?: string; authMode: AuthMode; baseUrl: string; isolatedNative?: boolean; apiProviderId?: string; }
export interface HarnessStartup { followLast: boolean; additional: Harness[]; }
export type HarnessUpdatePreferences = Partial<Record<Harness, boolean>>;
export interface HarnessUpdateStatus {
  version?: string;
  pending?: string;
  state: 'idle' | 'checking' | 'preparing' | 'ready' | 'current' | 'error' | 'external';
  detail?: string;
}
export type HarnessUpdates = Record<Harness, HarnessUpdateStatus>;
export interface RuntimeSelection { harness: Harness; conversationId?: string; }
export type Theme = 'light' | 'dark' | 'system';
export type QuotaRegion = 'auto' | 'zai' | 'bigmodel';
export interface ApiProvider extends ApiEndpoint { id: string; name: string; preset?: string; models: string[]; }
export interface Settings { apiProviders?: ApiProvider[]; deepseek: LaunchConfig; zcode: LaunchConfig; agents?: Partial<Record<AgentHarness, LaunchConfig>>; sharedApi?: SharedApiSettings; defaultWorkspace: string; startup?: HarnessStartup; harnessUpdates?: HarnessUpdatePreferences; autoAppUpdate?: boolean; language?: LanguagePreference; theme?: Theme; accentColor?: AccentColor; quotaRegion?: QuotaRegion; showTokenSpeed?: boolean; showCacheHitRate?: boolean; }
export interface AppUpdateStatus {
  version: string; state: 'portable' | 'unconfigured' | 'idle' | 'checking' | 'current' | 'downloading' | 'ready' | 'installing' | 'error';
  available?: string; notes?: string; downloaded?: number; total?: number; detail?: string;
}
export interface ConnectionKeys extends Partial<Record<Harness, string>> { sharedApi?: string; reuseApiFrom?: Harness; zcodeUsage?: string | null; providerKeys?: Record<string,string>; }
export interface ReasoningLevel { id: string; label: string; nativeValue: string; }
export interface ModelReasoning { modelId: string; harness: Harness; levels: ReasoningLevel[]; defaultLevel?: string; sourceUrl?: string; verifiedAt?: string; }
export interface NativeModel { id: string; label: string; }
export interface NativeModelCatalog { models: NativeModel[]; currentModel?: string; reasoning: ModelReasoning; }
export interface SettingsView extends Settings { hasDeepseekKey: boolean; hasZcodeKey: boolean; hasZcodeUsageKey: boolean; hasSharedApiKey?: boolean; hasAgentKeys?: Partial<Record<AgentHarness, boolean>>; }
export interface ContextUsage {
  harness: Harness;
  modelId: string;
  revision: number;
  usedTokens: number;
  windowTokens: number;
  source: 'reported' | 'native-estimate';
}
export interface UsageWindow {
  name: string;
  remainingPercent: number;
  resetAt?: number;
}
export interface WalletBalance {
  name: string;
  currency: string;
  amount: string;
}
export type UsageSection<T> =
  | { status: 'ready'; rows: T[]; source: string }
  | { status: 'unavailable' | 'not-connected' | 'error'; detail: string };
export interface AccountUsage {
  harness: Harness;
  authMode: LaunchConfig['authMode'];
  checkedAt: number;
  plan: UsageSection<UsageWindow>;
  balance: UsageSection<WalletBalance>;
  consoleUrl?: string;
}
export type TokenDay = { day: string } & Record<Harness, number>;
export interface NativeBinding {
  sessionId: string;
  revision: number;
  location?: string;
  nativeCheckpoint?: { version: string; content: string; turnId?: number };
  seed?: { file: string; view: 'resume' | 'archive' };
}
interface LegacyHistorySource { harness: Harness; location: string; }
export interface Conversation { lastSubmission?:string;
  permissionByHarness?: Partial<Record<Harness, string>>;
  id: string; title: string; workspace: string; harness: Harness;
  origin?: {source: LegacyHistorySource; sessionId?: string; workspace?: string};
  createdAt: number; updatedAt: number; revision: number; state: RunState;
  bindings: Partial<Record<Harness, NativeBinding>>; canonicalPath?: string; canonicalRevision?: number;
  modelId?: string;
  error?: string; lastSyncAt?: number;
  importedFrom?: LegacyHistorySource & { sessionId: string; importedAt: number };
  reasoningByModel?: Record<string, string>;
  workspaceMissing?: boolean;
  contextUsage?: ContextUsage;
  turnMetrics?: { tokensPerSecond: number | null; cacheHitPercent: number | null } | null;
}
export interface DisplayItem { runId?:string; files?: {path:string; action:'read'|'write'}[];
  id: string; kind: 'user' | 'assistant' | 'reasoning' | 'tool' | 'command' | 'notice' | 'error';
  text: string; harness: Harness; time: number; toolName?: string; commandName?: string; input?: string;
  status?: 'running' | 'done' | 'error';
}
export interface Approval { id: string; conversationId: string; kind: 'permission' | 'question'; title: string; detail: string; raw: unknown; }
export interface RuntimeHealth { harness: Harness; available: boolean; executable: string; detail: string; }
export interface Bootstrap { workbench?: import('./workbench').Workbench; approvals?: Approval[]; conversations: Conversation[]; projects: string[]; projectOrigins?: Record<string,Harness>; settings: SettingsView; health: RuntimeHealth[]; dataDir: string; reasoning: ModelReasoning[]; startupRoute?: RuntimeSelection; }
export type DesktopEvent =
  | { type: 'app-update'; status: AppUpdateStatus }
  | { type: 'conversation'; conversation: Conversation }
  | { type: 'item'; conversationId: string; item: DisplayItem }
  | { type: 'approval'; approval: Approval }
  | { type: 'approval-cleared'; id: string }
  | { type: 'diagnostic'; conversationId: string; message: string }
  | { type: 'harness-updates'; status: HarnessUpdates };
export interface ContextDetails { canonical: unknown; path: string | null; nativeEvents: number; }
export interface ProjectFile { name: string; path: string; kind: 'directory' | 'file' | 'link'; }
export interface DirectoryListing { entries: ProjectFile[]; truncated: boolean; }
export interface FilePreview {
  version?:string;
  path: string; parent: string; text: string; binary: boolean; truncated: boolean; size: number;
  image?: { mime: 'image/png' | 'image/jpeg' | 'image/gif' | 'image/webp' | 'image/bmp'; base64: string };
}
export interface GitChange { path: string; oldPath?: string; index: string; worktree: string; }
export interface GitStatus { available: boolean; repository: boolean; branch: string; changes: GitChange[]; }
export interface DiffPreview { version?:string; oldPath?:string; path: string; parent: string; staged: string; unstaged: string; truncated: boolean; }
export interface DesktopApi {
  saveWorkbench(value:import('./workbench').Workbench):Promise<void>;
  searchFiles(workspace:string,query:string,ticket:string):Promise<string[]>;
  reviewVersions(workspace:string,paths:string[]):Promise<Record<string,string>>;
  cancelSearch(ticket:string):Promise<void>;
  appUpdateStatus(): Promise<AppUpdateStatus>;
  checkAppUpdate(): Promise<AppUpdateStatus>;
  installAppUpdate(): Promise<void>;
  launchAgentLogin(harness: 'kimi' | 'codex'): Promise<void>;
  nativeModels(scope: { harness: AgentHarness; workspace: string; modelId: string }): Promise<NativeModelCatalog>;
  listCommands(scope: { harness: Harness; workspace: string; modelId: string; id?: string }): Promise<HarnessCommand[]>;
  listPermissions(scope: { harness: Harness; workspace: string; modelId: string }): Promise<{ current?: string; options: { id: string; label: string; description?: string; fullAccess?: boolean }[] }>;
  selectPermission(id: string, harness: Harness, mode: string): Promise<Conversation>;
  harnessUpdateStatus(): Promise<HarnessUpdates>;
  checkHarnessUpdates(): Promise<HarnessUpdates>;
  selectReasoning(id: string, level?: string): Promise<Conversation>;
  relocateConversation(id: string, workspace: string): Promise<Conversation>;
  bootstrap(): Promise<Bootstrap>;
  rememberRuntime(selection: RuntimeSelection): Promise<void>;
  addProject(workspace: string, preferredHarness?: Harness): Promise<string>;
  createProject(parent: string, name: string, preferredHarness?: Harness): Promise<string>;
  accountUsage(harness: Harness, refresh?: boolean): Promise<AccountUsage>;
  tokenActivity(): Promise<TokenDay[]>;
  usageReport(): Promise<{ harness: Harness; time: number; provider: string | null; model: string | null; tokens: number; input: number | null; output: number | null; cached: number | null; durationMs: number | null; firstContentMs: number | null }[]>;
  createConversation(workspace: string, harness: Harness): Promise<Conversation>;
  loadConversation(id: string): Promise<{ conversation: Conversation; items: DisplayItem[] }>;
  send(id: string, text: string, submission?:string): Promise<void>;
  stop(id: string): Promise<void>;
  switchHarness(id: string, harness: Harness): Promise<Conversation>;
  selectModel(id: string, modelId: string): Promise<Conversation>;
  saveSettings(settings: Settings, keys?: ConnectionKeys): Promise<SettingsView>;
  chooseDirectory(): Promise<string | null>;
  chooseExecutable(): Promise<string | null>;
  context(id: string): Promise<ContextDetails>;
  answerApproval(id: string, allow: boolean, answer?: string): Promise<void>;
  openPath(path: string): Promise<void>;
  openLink(url: string): Promise<void>;
  listFiles(workspace: string, relativePath?: string): Promise<DirectoryListing>;
  readFile(workspace: string, relativePath: string): Promise<FilePreview>;
  readFileReference(workspace: string, reference: FileReference): Promise<FilePreview>;
  gitStatus(workspace: string): Promise<GitStatus>;
  gitDiff(workspace: string, relativePath: string): Promise<DiffPreview>;
  onEvent(callback: (event: DesktopEvent) => void): () => void;
}
