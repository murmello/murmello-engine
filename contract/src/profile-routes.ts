import { z } from 'zod';
import { agentRouteSchemas } from './agent-routes.ts';
import { ownProfile, profileId, recordRevision, runtimeType } from './agents.ts';
import { type Refusal, type Route, route } from './route.ts';

/**
 * Profiles: what agents are made on. A profile is a settings folder of a coding agent's own that the engine keeps: an
 * agent made on one reads its settings, instructions, skills, subagents, commands, plugins and MCP servers from that
 * folder, and keeps its conversations and its sign-in there. Only Claude Code has them (`claude-code`, whose settings
 * folder is its `CLAUDE_CONFIG_DIR`). The person's own settings folder is listed with them as `own`: what an agent
 * made on no profile is on, never made, renamed or removed through the engine.
 *
 * A sign-in belongs to its profile and is the coding agent's own to make and to keep: the engine starts it and passes
 * on the address to open, and never reads what it stores. A new profile is signed out, a copy included.
 */
const named = <T extends z.ZodType>(schema: T, id: string, description: string): T => {
  agentRouteSchemas.add(schema, { id, description });
  return schema;
};
const refuse = (status: number, code: string, when: string): Refusal => ({ status, code, when });

/** A profile's name: trimmed, then 1 to 80 characters, and no NUL. */
const profileName = z
  .string()
  .trim()
  .refine((name) => [...name].length >= 1 && [...name].length <= 80, {
    message: 'a profile name is 1 to 80 characters',
  })
  .refine((name) => !name.includes('\0'), { message: 'a profile name has no NUL' });

/** A profile a path or a request names: one the engine keeps, or the person's own. */
const anyProfileId = z.union([profileId, z.literal(ownProfile)]);
const profilePath = z.object({ id: anyProfileId }).strict();

export const profileAccount = named(
  z.object({
    signedIn: z.boolean(),
    method: z
      .string()
      .nullable()
      .describe('How, in the coding agent’s own word: a claude.ai sign-in, an API key, a cloud’s own'),
    email: z.string().nullable(),
    organization: z.string().nullable(),
    subscription: z.string().nullable().describe('The plan of a claude.ai sign-in, in the coding agent’s own word'),
  }),
  'ProfileAccount',
  'Who a profile is signed in as, as its coding agent says it.',
);

export const profileHolds = named(
  z.object({
    instructions: z.boolean().describe('Whether it has instructions of its own (`CLAUDE.md`)'),
    skills: z.array(z.string()),
    subagents: z.array(z.string()),
    commands: z.array(z.string()),
    plugins: z.array(z.string()).describe('The plugins its settings turn on, each as `name@marketplace`'),
    servers: z.array(z.string()).describe('Its MCP servers'),
  }),
  'ProfileHolds',
  'What a profile’s folder holds that an agent on it starts with, by name; at most 200 of a kind.',
);

export const profileSignIn = named(
  z.object({
    url: z
      .string()
      .nullable()
      .describe('The address to open in a browser to sign in; null until the coding agent has said it'),
  }),
  'ProfileSignIn',
  'A sign-in under way.',
);

export const profile = named(
  z.object({
    id: anyProfileId,
    name: z.string(),
    runtime: runtimeType.describe('The coding agent whose settings folder it is'),
    own: z.boolean().describe('The person’s own settings folder, which the engine lists and doesn’t keep'),
    workspace: z
      .boolean()
      .describe('The Workspace agent’s (`workspaceProfile`): the engine’s own, never renamed or removed'),
    directory: z.string().describe('Its settings folder, a full path on this machine'),
    revision: recordRevision.optional().describe('Absent for the person’s own, as `createdAt` and `updatedAt` are'),
    createdAt: z.string().optional(),
    updatedAt: z.string().optional(),
    agents: z.number().int().min(0).describe('How many agents on this machine are on it'),
    account: profileAccount.nullable().describe('Null when the coding agent didn’t say, or isn’t installed'),
    holds: profileHolds,
    signIn: profileSignIn.nullable().describe('The sign-in under way for it; null when there is none'),
  }),
  'Profile',
  'A profile on this machine.',
);

export const profileList = named(
  z.object({
    profiles: z
      .array(profile)
      .describe('The person’s own first, then the Workspace agent’s, then the ones the person made, the oldest first'),
  }),
  'ProfileList',
  'The profiles on this machine.',
);
export const profileAnswer = named(z.object({ profile }), 'ProfileAnswer', 'One profile.');

export const createProfileRequest = named(
  z
    .object({
      name: profileName,
      from: anyProfileId
        .optional()
        .describe(
          'The profile it starts as a copy of (`own`: the person’s own): its settings, instructions, key bindings, skills, subagents, commands, output styles, rules, plugins and MCP servers, and nothing of its conversations, its history or its sign-in. Absent: empty',
        ),
    })
    .strict(),
  'CreateProfileRequest',
  'A new profile.',
);
export const renameProfileRequest = named(
  z.object({ name: profileName }).strict(),
  'RenameProfileRequest',
  'A profile’s new name.',
);
export const profileSignInAnswer = named(
  z.object({ signIn: profileSignIn }),
  'ProfileSignInAnswer',
  'The sign-in started, or the one already under way.',
);
export const profileSignInCode = named(
  z
    .object({
      code: z
        .string()
        .trim()
        .min(1)
        .max(1024)
        .refine((code) => !/\p{Cc}/u.test(code), { message: 'a code has no control character' }),
    })
    .strict(),
  'ProfileSignInCode',
  'The code the browser showed at the end of a sign-in.',
);

const profileNotFound = refuse(404, 'profile_not_found', 'No profile on this machine has that id');
const profileIsOwn = refuse(409, 'profile_is_own', 'It is the person’s own settings folder');
const profileIsWorkspace = refuse(409, 'profile_is_workspace', 'It is the Workspace agent’s profile, the engine’s own');
const runtimeMissing = refuse(409, 'runtime_missing', "The profile's coding agent isn't installed on this machine");

const profiles = 'Profiles';

export const profileRoutes: readonly Route[] = [
  route({
    operation: 'listProfiles',
    method: 'GET',
    path: '/v1/profiles',
    group: profiles,
    summary: 'The profiles agents are made on, the person’s own first',
    description:
      'Each with who it is signed in as, what it holds and how many agents are on it, read from this machine as asked.',
    answers: { 200: profileList },
    refusals: [],
  }),
  route({
    operation: 'createProfile',
    method: 'POST',
    path: '/v1/profiles',
    group: profiles,
    summary: 'Makes a profile, empty or as a copy of another',
    description:
      'Its folder is made in the engine’s data, the person’s alone to read. It is signed out until `signInProfile`. Needs `start`, as every route that changes a profile does.',
    body: createProfileRequest,
    answers: { 201: profileAnswer },
    refusals: [
      refuse(404, 'profile_not_found', 'No profile has the id `from` names'),
      refuse(409, 'profile_failed', 'Its folder couldn’t be made, or the copy failed; nothing is left of it'),
    ],
  }),
  route({
    operation: 'getProfile',
    method: 'GET',
    path: '/v1/profiles/{id}',
    group: profiles,
    summary: 'One profile',
    description: 'Read again while a sign-in is under way to learn when it is done: `signIn` goes, and `account` says.',
    params: profilePath,
    answers: { 200: profileAnswer },
    refusals: [profileNotFound],
  }),
  route({
    operation: 'renameProfile',
    method: 'PATCH',
    path: '/v1/profiles/{id}',
    group: profiles,
    summary: 'Renames a profile',
    params: profilePath,
    body: renameProfileRequest,
    answers: { 200: profileAnswer },
    refusals: [profileNotFound, profileIsOwn, profileIsWorkspace],
  }),
  route({
    operation: 'deleteProfile',
    method: 'DELETE',
    path: '/v1/profiles/{id}',
    group: profiles,
    summary: 'Removes a profile and its folder',
    description:
      'Its settings go, and with them the conversations its agents kept there. It is signed out first, so nothing of its sign-in is left on the machine.',
    params: profilePath,
    answers: { 204: null },
    refusals: [
      profileNotFound,
      profileIsOwn,
      profileIsWorkspace,
      refuse(409, 'profile_in_use', 'An agent on this machine is on it, ended ones included'),
    ],
  }),
  route({
    operation: 'signInProfile',
    method: 'POST',
    path: '/v1/profiles/{id}/sign-in',
    group: profiles,
    summary: 'Starts a profile’s sign-in, or answers the one under way',
    description:
      'The coding agent’s own sign-in, run for the profile: it opens a browser on the engine’s machine, and the address it says is answered for a person whose browser is on another. It ends when the person is done in the browser, when the code the browser showed is given (`giveProfileSignInCode`), when it is given up (`cancelProfileSignIn`), or after ten minutes.',
    params: profilePath,
    bodyOptional: true,
    answers: { 200: profileSignInAnswer },
    refusals: [profileNotFound, runtimeMissing, refuse(409, 'sign_in_failed', 'The sign-in didn’t start')],
  }),
  route({
    operation: 'cancelProfileSignIn',
    method: 'DELETE',
    path: '/v1/profiles/{id}/sign-in',
    group: profiles,
    summary: 'Gives up the sign-in under way',
    description: 'Answers 204 when there is none, too.',
    params: profilePath,
    answers: { 204: null },
    refusals: [profileNotFound],
  }),
  route({
    operation: 'giveProfileSignInCode',
    method: 'POST',
    path: '/v1/profiles/{id}/sign-in/code',
    group: profiles,
    summary: 'Gives the sign-in under way the code the browser showed',
    description:
      'For a browser on another machine than the engine’s, which can’t hand the sign-in over itself. Whether the code was right shows in the profile: `account` says once it is signed in.',
    params: profilePath,
    body: profileSignInCode,
    answers: { 204: null },
    refusals: [profileNotFound, refuse(409, 'sign_in_not_started', 'No sign-in is under way for it')],
  }),
  route({
    operation: 'signOutProfile',
    method: 'POST',
    path: '/v1/profiles/{id}/sign-out',
    group: profiles,
    summary: 'Signs a profile out',
    description: 'The coding agent’s own sign-out, run for the profile. A sign-in under way is given up.',
    params: profilePath,
    bodyOptional: true,
    answers: { 204: null },
    refusals: [profileNotFound, runtimeMissing, refuse(409, 'sign_out_failed', 'The coding agent didn’t sign it out')],
  }),
];
