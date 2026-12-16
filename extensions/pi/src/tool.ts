// What every tool of the extension is: a plain definition (name, description, JSON Schema
// parameters) plus an `execute` that talks to the agent daemon, so tools run and test without
// pi's runtime. Results carry model-facing content and `details` for rendering.

import type { AgentClient } from './client.ts';

/** Model-facing content of a result. */
export type Content = { type: 'text'; text: string };

/** What a tool returns to pi. */
export interface ToolResult<D> {
  content: Content[];
  details: D;
}

/** One call of a tool. */
export interface ToolCall {
  /** The session's agent daemon. */
  client: AgentClient;
  /** pi's tool call id: the idempotency key of everything the call does. */
  id: string;
}

/** A tool independent of pi's types. */
export interface Tool<P, D> {
  name: string;
  label: string;
  description: string;
  promptSnippet: string;
  parameters: object;
  execute(call: ToolCall, params: P): Promise<ToolResult<D>>;
}

/** A single text block. */
export const text = (s: string): Content[] => [{ type: 'text', text: s }];
