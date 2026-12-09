import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { z } from 'zod';
import {
  contractName,
  contractVersion,
  conversationSchemas,
  openApiDocument,
  routeSchemas,
  routes,
} from '../src/index.ts';

/**
 * Writes the contract's documents from its declarations: `openapi.json` (the engine's routes) and
 * `conversation.schema.json` (what a conversation's WebSocket carries, which the routes document refers to).
 */
const folder = (name: string) => fileURLToPath(new URL(`../${name}`, import.meta.url));
const write = (name: string, document: unknown) =>
  writeFileSync(folder(name), `${JSON.stringify(document, null, 2)}\n`);

write(
  'openapi.json',
  openApiDocument(
    {
      title: 'Murmello engine API',
      description:
        'Every route an app uses on a machine’s Murmello engine: its agents and their conversation, terminals, ports, files, git and worktree; the boards; the coding agents installed; and its events. A refusal is `{ error: code }` with its status; each response lists its codes in x-codes. A WebSocket route says what its connection carries in x-websocket.',
      version: contractName(contractVersion),
    },
    routes,
    routeSchemas,
  ),
);

const { schemas } = z.toJSONSchema(conversationSchemas, {
  io: 'input',
  uri: (id) => `#/$defs/${id}`,
}) as { schemas: Record<string, Record<string, unknown>> };
write('conversation.schema.json', {
  $schema: 'https://json-schema.org/draft/2020-12/schema',
  title: 'Murmello conversation protocol',
  $defs: Object.fromEntries(
    Object.entries(schemas)
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([id, { $schema: _schema, $id: _id, ...schema }]) => [id, schema]),
  ),
});
