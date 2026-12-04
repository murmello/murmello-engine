import { z } from 'zod';

/**
 * How a route of the engine's API is declared. The OpenAPI document is written from these declarations
 * (`scripts/write.ts`), the engine is held to them, and clients are generated from the document. A declaration says
 * only what crosses the wire, so any engine that keeps it serves any app built on it.
 *
 * Paths are written as OpenAPI writes them, `/v1/agents/{id}`. Bodies and answers are zod schemas named in a registry,
 * so each becomes a schema of its own in the document, and a generated client has a type by that name. What the engine
 * sends leaves room for fields added later (an app ignores what it doesn't know); what an app sends doesn't (a body is
 * strict, and the engine refuses a field it doesn't know).
 */
export type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';

/** A refusal, as every route answers one: `{ error: code }` with its HTTP status, and when it is answered. */
export type Refusal = { status: number; code: string; when: string };

/** The refusals any route may answer, declared once rather than on each. */
export const everyRouteRefusals: readonly Refusal[] = [
  {
    status: 400,
    code: 'invalid_request',
    when: 'A path parameter, the query or the body is not what the route declares',
  },
  { status: 401, code: 'unauthorized', when: 'No valid bearer token' },
  { status: 413, code: 'request_too_large', when: 'The body is larger than the route takes' },
  { status: 500, code: 'internal_error', when: 'The engine failed in a way it has no code for' },
];

/** A body that isn't JSON: bytes of a content type, and the headers that come with them. */
export type Raw = { raw: string; headers?: Record<string, string> };

export const isRaw = (body: unknown): body is Raw => typeof body === 'object' && body !== null && 'raw' in body;

/**
 * Messages declared in another of the contract's documents: the document refers to them there (`ref`, a JSON Pointer
 * into that document), and a client checks them with the same schema.
 */
export type External = { ref: string; schema: z.ZodType };

export const external = (ref: string, schema: z.ZodType): External => ({ ref, schema });

const isExternal = (messages: unknown): messages is External =>
  typeof messages === 'object' && messages !== null && 'ref' in messages && 'schema' in messages;

/**
 * What a WebSocket route's connection carries: what each side sends as JSON, one object per text frame, what binary
 * frames carry (when the connection has any), and how it ends.
 */
export type Socket = {
  app: z.ZodType | External;
  server: z.ZodType | External;
  /**
   * Messages the engine sends only to an app that asked for them, each under the query parameter that asks. An app
   * that doesn't name the parameter is never sent one, so a message added here later breaks no app built before it.
   */
  asked?: Record<string, z.ZodType>;
  /** What binary frames carry, both ways; absent when the connection has none. */
  binary?: string;
  /** Each close code the engine may end the connection with, and what it means for the app. */
  closes: Record<number, string>;
};

export type Route = {
  /** A stable name for the operation: a generated client's method name. Never reused for another operation. */
  operation: string;
  method: Method;
  path: string;
  /** The part of the API it belongs to: a tag in the document, a section in its docs. */
  group: string;
  summary: string;
  description?: string;
  params?: z.ZodObject;
  query?: z.ZodObject;
  body?: z.ZodType | Raw;
  /** The body may be left out entirely (an empty POST), as well as sent. */
  bodyOptional?: boolean;
  /** Each success status and its answer; null for one with no body (204), `Raw` for one that isn't JSON. */
  answers: Partial<Record<200 | 201 | 202 | 204, z.ZodType | Raw | null>>;
  /** Refusals beyond `everyRouteRefusals`. */
  refusals: readonly Refusal[];
  /** Answers 304 with no body to a request whose If-None-Match names the answer's current ETag. */
  conditional?: boolean;
  /** A WebSocket: the request upgrades, and `socket` says what the connection carries. */
  socket?: Socket;
};

/** Checks what a type can't about a route's declaration, and returns it. */
export function route(declared: Route): Route {
  const fail = (why: string) => {
    throw new Error(`${declared.operation}: ${why}`);
  };
  if (!declared.path.startsWith('/v1/')) fail('a path starts with /v1/');
  const named = [...declared.path.matchAll(/\{([a-z]+)\}/gi)].map((match) => match[1]);
  const params = Object.keys(declared.params?.shape ?? {});
  if (named.join() !== params.join()) fail(`the path names ${named.join()} but params declares ${params.join()}`);
  const codes = declared.refusals.map((refusal) => `${refusal.status} ${refusal.code}`);
  if (new Set(codes).size !== codes.length) fail('a refusal is declared twice');
  if (declared.socket && declared.method !== 'GET') fail('a WebSocket opens with GET');
  for (const parameter of Object.keys(declared.socket?.asked ?? {})) {
    if (!(parameter in (declared.query?.shape ?? {})))
      fail(`its ${parameter} messages are asked for by an undeclared query parameter`);
  }
  return declared;
}

/** The registry a group of routes names its bodies and answers in; each name is a schema in the document. */
export type SchemaRegistry = z.core.$ZodRegistry<{ id: string; description?: string; examples?: unknown[] }>;

/** Names `schema` as `id` in `registry`, so the document holds it once and refers to it. */
export const named = <T extends z.ZodType>(registry: SchemaRegistry, schema: T, id: string, description: string): T => {
  registry.add(schema, { id, description });
  return schema;
};

/**
 * Adds a schema declared in another registry to `registry` under the same name, so the document refers to it rather
 * than copying it.
 */
export function reuse<T extends z.ZodType>(registry: SchemaRegistry, from: SchemaRegistry, schema: T): T {
  const meta = from.get(schema);
  if (!meta) throw new Error('reuse: the schema has no name in the registry it comes from');
  if (!registry.has(schema)) registry.add(schema, meta);
  return schema;
}

/** A JSON Schema object, as zod writes one. */
type JsonSchema = Record<string, unknown>;

function reference(registry: SchemaRegistry, schema: z.ZodType, what: string): JsonSchema {
  const meta = registry.get(schema);
  if (!meta) throw new Error(`${what} is not named in the routes' registry`);
  return { $ref: `#/components/schemas/${meta.id}` };
}

const messages = (registry: SchemaRegistry, declared: z.ZodType | External, what: string): JsonSchema =>
  isExternal(declared) ? { $ref: declared.ref } : reference(registry, declared, what);

function parameters(where: 'path' | 'query', object: z.ZodObject | undefined) {
  if (!object) return [];
  const schema = z.toJSONSchema(object, { io: 'input' }) as {
    properties?: Record<string, JsonSchema>;
    required?: string[];
  };
  return Object.entries(schema.properties ?? {}).map(([name, property]) => {
    const { description, ...rest } = property as JsonSchema & { description?: string };
    const required = where === 'path' || (schema.required ?? []).includes(name);
    return { name, in: where, required, ...(description ? { description } : {}), schema: rest };
  });
}

const binary = (contentType: string) => ({ [contentType]: { schema: { type: 'string', format: 'binary' } } });

function responses(declared: Route, registry: SchemaRegistry) {
  const out: Record<string, unknown> = {};
  for (const [status, answer] of Object.entries(declared.answers)) {
    if (!answer) out[status] = { description: declared.summary };
    else if (isRaw(answer)) {
      const headers = Object.entries(answer.headers ?? {}).map(([name, description]) => [
        name,
        { description, schema: { type: 'string' } },
      ]);
      out[status] = {
        description: declared.summary,
        content: binary(answer.raw),
        ...(headers.length ? { headers: Object.fromEntries(headers) } : {}),
      };
    } else {
      const schema = reference(registry, answer, `${declared.operation}'s ${status}`);
      out[status] = { description: declared.summary, content: { 'application/json': { schema } } };
    }
  }
  if (declared.conditional) out['304'] = { description: 'Unchanged since the ETag the request named' };
  if (declared.socket) out['101'] = { description: 'The connection is upgraded to a WebSocket' };
  const refusals = [...everyRouteRefusals, ...declared.refusals];
  for (const status of [...new Set(refusals.map((refusal) => refusal.status))].sort()) {
    const here = refusals.filter((refusal) => refusal.status === status);
    out[String(status)] = {
      description: here.map((refusal) => `${refusal.code}: ${refusal.when}`).join('\n'),
      'x-codes': here.map((refusal) => refusal.code),
      content: { 'application/json': { schema: { $ref: '#/components/schemas/Refusal' } } },
    };
  }
  return out;
}

function websocket(socket: Socket, operation: string, registry: SchemaRegistry) {
  const asked = Object.entries(socket.asked ?? {}).map(([parameter, schema]) => [
    parameter,
    reference(registry, schema, `${operation}'s ${parameter} messages`),
  ]);
  return {
    app: messages(registry, socket.app, `${operation}'s app messages`),
    server: messages(registry, socket.server, `${operation}'s server messages`),
    ...(asked.length ? { asked: Object.fromEntries(asked) } : {}),
    ...(socket.binary ? { binary: socket.binary } : {}),
    closes: socket.closes,
  };
}

function requestBody(declared: Route, registry: SchemaRegistry) {
  const body = declared.body;
  if (!body) return {};
  const content = isRaw(body)
    ? binary(body.raw)
    : { 'application/json': { schema: reference(registry, body, `${declared.operation}'s body`) } };
  return { requestBody: { required: !declared.bodyOptional, content } };
}

/**
 * The routes as an OpenAPI 3.1 document. Its schemas are the registry's, as JSON Schema 2020-12 (OpenAPI 3.1's own);
 * a refusal's codes are listed with its status (`x-codes`), and a WebSocket route says what its connection carries
 * (`x-websocket`: its `asked` messages are sent only to an app whose request named the query parameter they are under).
 */
export function openApiDocument(
  info: { title: string; description: string; version: string },
  routes: readonly Route[],
  registry: SchemaRegistry,
) {
  const { schemas } = z.toJSONSchema(registry, { io: 'input', uri: (id) => `#/components/schemas/${id}` }) as {
    schemas: Record<string, JsonSchema>;
  };
  const components = Object.entries(schemas)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([id, { $schema: _schema, $id: _id, ...schema }]) => [id, schema]);
  const paths: Record<string, Record<string, unknown>> = {};
  const operations = new Set<string>();
  for (const declared of routes) {
    if (operations.has(declared.operation)) throw new Error(`${declared.operation} is declared twice`);
    operations.add(declared.operation);
    const conditional = declared.conditional
      ? [{ name: 'If-None-Match', in: 'header', required: false, schema: { type: 'string' } }]
      : [];
    const path = paths[declared.path] ?? {};
    paths[declared.path] = path;
    path[declared.method.toLowerCase()] = {
      operationId: declared.operation,
      tags: [declared.group],
      summary: declared.summary,
      ...(declared.description ? { description: declared.description } : {}),
      parameters: [...parameters('path', declared.params), ...parameters('query', declared.query), ...conditional],
      ...requestBody(declared, registry),
      responses: responses(declared, registry),
      ...(declared.socket ? { 'x-websocket': websocket(declared.socket, declared.operation, registry) } : {}),
    };
  }
  return {
    openapi: '3.1.0',
    info,
    jsonSchemaDialect: 'https://json-schema.org/draft/2020-12/schema',
    components: {
      securitySchemes: { bearer: { type: 'http', scheme: 'bearer' } },
      schemas: {
        Refusal: { type: 'object', properties: { error: { type: 'string' } }, required: ['error'] },
        ...Object.fromEntries(components),
      },
    },
    security: [{ bearer: [] }],
    paths: Object.fromEntries(Object.entries(paths).sort(([a], [b]) => a.localeCompare(b))),
  };
}
