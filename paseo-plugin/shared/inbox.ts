import { defineSubscription } from "@getpaseo/plugin";
import { z } from "zod";
import { EMBED_ID, JOB_ID } from "./embed.ts";

// `factory inbox` stdout holds three lists of up to 500 rows, escaped when non-ASCII.
export const INBOX_MAX_BUFFER = 8 * 1024 * 1024;

export const factoryInbox = defineSubscription({
  name: "factory.inbox",
  input: z.object({}),
  event: z.object({
    count: z.number().int().min(0),
    jobs: z
      .array(
        z.object({
          id: z.string().regex(JOB_ID),
          project: z.string().max(128),
          title: z.string().max(200),
        }),
      )
      .max(500)
      .default([]),
    sessions: z
      .array(
        z.object({
          id: z.string().regex(JOB_ID),
          project: z.string().max(128),
          title: z.string().max(200),
          server: z.string().regex(EMBED_ID),
          agent: z.string().regex(EMBED_ID),
        }),
      )
      .max(500)
      .default([]),
  }),
});

export type InboxEvent = z.output<typeof factoryInbox.event>;
