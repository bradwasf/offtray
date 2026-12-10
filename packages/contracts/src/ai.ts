import { z } from 'zod';
import { ConversationId, FolderId, MailboxId, OperationId } from './ids';

/*
 * Optional local AI features through an Ollama-compatible server on the same
 * machine as offtray-server. Off by default; while off the server never
 * contacts the endpoint. Mail is untrusted data for the model: results are
 * suggestions shown as plain text, and nothing is applied, sent or changed
 * unless the owner clicks an ordinary action. See docs/features/local-ai.md.
 */

/** Where a stock Ollama install listens. */
export const DEFAULT_AI_ENDPOINT = 'http://127.0.0.1:11434';

export const AiSettings = z.object({
  /** Off by default. While off, no request is ever made to the endpoint. */
  enabled: z.boolean(),
  /**
   * Base URL of the local model server: `http://` followed by a loopback
   * host (`127.0.0.1` or another `127.x.y.z`, `[::1]` or `localhost`) and an
   * explicit port, with no path, query, credentials or fragment. The server
   * rejects anything else when it is saved and checks it again on every
   * connection.
   */
  endpoint: z.string().min(1).max(100),
  /** The model, as the local server names it; `null` until the owner picks one. */
  model: z.string().min(1).max(200).nullable(),
});
export type AiSettings = z.infer<typeof AiSettings>;

export const DEFAULT_AI_SETTINGS: AiSettings = {
  enabled: false,
  endpoint: DEFAULT_AI_ENDPOINT,
  model: null,
};

/** One model installed on the local server (`/api/tags`). */
export const AiModel = z.object({
  name: z.string().min(1).max(200),
  /** Size on disk as the local server reports it. */
  sizeBytes: z.number().int().nonnegative().nullable(),
  /** For example `8B`. */
  parameterSize: z.string().max(32).nullable(),
  family: z.string().max(64).nullable(),
});
export type AiModel = z.infer<typeof AiModel>;

export const AiModelList = z.object({ items: z.array(AiModel).max(200) });
export type AiModelList = z.infer<typeof AiModelList>;

export const AiTask = z.enum([
  'summarize',
  'action_items',
  'suggest_labels',
  'draft_reply',
  /** Which of the owner's app-only folders fits (ADR 0025). Applied only by the owner's click. */
  'suggest_folder',
]);
export type AiTask = z.infer<typeof AiTask>;

export const AiTaskRequest = z.object({
  /** Chosen by the client; `cancelAiTask` with the same id stops the request. */
  taskId: OperationId,
  task: AiTask,
  conversationId: ConversationId,
});
export type AiTaskRequest = z.infer<typeof AiTaskRequest>;

/** An action item the model found. Plain text; never interpreted or linked. */
export const AiActionItem = z.object({
  text: z.string().min(1).max(300),
  /** A due date or time as the mail words it, or `null`. Never parsed. */
  due: z.string().min(1).max(80).nullable(),
});
export type AiActionItem = z.infer<typeof AiActionItem>;

/** An existing label or folder of the conversation's account. */
export const AiLabelSuggestion = z.object({
  mailboxId: MailboxId,
  /** Its display path, segments joined with ` / `. */
  name: z.string().min(1).max(1024),
});
export type AiLabelSuggestion = z.infer<typeof AiLabelSuggestion>;

/** An existing app-only folder. */
export const AiFolderSuggestion = z.object({
  folderId: FolderId,
  name: z.string().min(1).max(64),
});
export type AiFolderSuggestion = z.infer<typeof AiFolderSuggestion>;

const resultBase = {
  /** The model that produced the result. */
  model: z.string().min(1).max(200),
  /** True when the conversation was cut to fit the input limit. */
  inputTruncated: z.boolean(),
};

/**
 * A validated suggestion. Free text is plain text: show it as text, never as
 * markup, and never act on it without an explicit owner click.
 */
export const AiTaskResult = z.discriminatedUnion('task', [
  z.object({
    task: z.literal('summarize'),
    ...resultBase,
    summary: z.string().min(1).max(1500),
  }),
  z.object({
    task: z.literal('action_items'),
    ...resultBase,
    items: z.array(AiActionItem).max(10),
  }),
  z.object({
    task: z.literal('suggest_labels'),
    ...resultBase,
    labels: z.array(AiLabelSuggestion).max(5),
    /** Suggestions dropped because no such label or folder exists (or it is already applied). */
    dropped: z.number().int().nonnegative(),
  }),
  z.object({
    task: z.literal('draft_reply'),
    ...resultBase,
    body: z.string().min(1).max(4000),
  }),
  z.object({
    task: z.literal('suggest_folder'),
    ...resultBase,
    /** `null` when the model chose none, or named a folder that does not exist (then `dropped` is 1). */
    folder: AiFolderSuggestion.nullable(),
    dropped: z.number().int().min(0).max(1),
  }),
]);
export type AiTaskResult = z.infer<typeof AiTaskResult>;
