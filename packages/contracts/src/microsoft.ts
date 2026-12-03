import { z } from 'zod';

/**
 * Microsoft Entra tenant the sign-in uses: `common` (work, school and
 * personal accounts), `consumers` (personal Microsoft accounts only, such as
 * Outlook.com), `organizations` (work or school accounts only), a tenant ID
 * (GUID) or a verified tenant domain such as `contoso.onmicrosoft.com`.
 * It must match the "supported account types" of the owner's own app
 * registration.
 */
export const MicrosoftTenant = z
  .string()
  .min(1)
  .max(253)
  .regex(
    /^(?:common|consumers|organizations|[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}|(?:[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.)+[A-Za-z]{2,63})$/,
  );
export type MicrosoftTenant = z.infer<typeof MicrosoftTenant>;

/** Create a Microsoft (Outlook.com, Microsoft 365) account from a completed authorization. */
export const MicrosoftAccountRequest = z.object({
  provider: z.literal('microsoft-graph'),
  /** Reference to a completed OAuth authorization held by the server. */
  authorizationId: z.string().min(1).max(128),
  displayName: z.string().min(1).max(128).optional(),
});
export type MicrosoftAccountRequest = z.infer<typeof MicrosoftAccountRequest>;
