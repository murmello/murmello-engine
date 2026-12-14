import { z } from 'zod';

export type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';

export type Refusal = { status: number; code: string; when: string };

export const everyRouteRefusals: readonly Refusal[] = [
  {
    status: 400,
    code: 'invalid_request',
    when: 'A path parameter, the query or the body is not what the route declares',
  },
  { status: 401, code: 'unauthorized', when: 'No valid bearer token' },
  {
    status: 403,
    code: 'forbidden',
    when: 'The caller may not do this here (as this machine’s level says, for another computer), or it is bound to another agent',
  },
  { status: 413, code: 'request_too_large', when: 'The body is larger than the route takes' },
  { status: 500, code: 'internal_error', when: 'The engine failed in a way it has no code for' },
];

export type Raw = { raw: string };

export const isRaw = (body: unknown): body is Raw => typeof body === 'object' && body !== null && 'raw' in body;

export type External = { ref: string; schema: z.ZodType };

export const external = (ref: string, schema: z.ZodType): External => ({ ref, schema });

const isExternal = (messages: unknown): messages is External =>
  typeof messages === 'object' && messages !== null && 'ref' in messages && 'schema' in messages;

export type Socket = {
  app: z.ZodType | External;
  server: z.ZodType | External;
  asked?: Record<string, z.ZodType>;
  binary?: string;
  closes: Record<number, string>;
};

export type Route = {
  operation: string;
  method: Method;
  path: string;
  group: string;
  summary: string;
  description?: string;
  params?: z.ZodObject;
  query?: z.ZodObject;
  body?: z.ZodType | Raw;
  bodyOptional?: boolean;
  answers: Partial<Record<200 | 201 | 202 | 204, z.ZodType | Raw | null>>;
  refusals: readonly Refusal[];
  conditional?: boolean;
  socket?: Socket;
};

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

export type SchemaRegistry = z.core.$ZodRegistry<{ id: string; description?: string; examples?: unknown[] }>;

export const named = <T extends z.ZodType>(registry: SchemaRegistry, schema: T, id: string, description: string): T => {
  registry.add(schema, { id, description });
  return schema;
};

export function reuse<T extends z.ZodType>(registry: SchemaRegistry, from: SchemaRegistry, schema: T): T {
  const meta = from.get(schema);
  if (!meta) throw new Error('reuse: the schema has no name in the registry it comes from');
  if (!registry.has(schema)) registry.add(schema, meta);
  return schema;
}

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
    else if (isRaw(answer)) out[status] = { description: declared.summary, content: binary(answer.raw) };
    else {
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
