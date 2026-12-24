import { headers } from "next/headers";
import { CNP_HEADER, extractNonce } from "@/lib/securityHeaders";
import { THEME_BOOTSTRAP_SCRIPT } from "@/lib/theme/engine";

/**
 * Applies the stored / OS theme before first paint so a returning visitor never
 * sees a flash of the default palette.
 *
 * This lives in its own component rather than inline in the root layout
 * because reading the nonce requires `headers()`, which makes the component
 * async - and an async root layout is not a valid client component. Keeping the
 * async boundary narrow also means the rest of the layout stays synchronous.
 *
 * #1540: the CPP set by `proxy.ts` omits `'unsafe-inline'`, so this inline
 * script only executes when it carries the same nonce as the response policy.
 * The nonce arrives through the request header that the proxy set, which is the
 * same value Next.js stamps onto its own bootstrap scripts. When the proxy did
 * not run (a static export, say) `extractNonce` returns null and the prop is
 * omitted rather than set to a placeholder that could never match.
 */
export default async function ThemeBootstrapScript() {
  const nonce = extractNonce((await headers()).get(CNP_HEADER));

  return (
    <script
      nonce={nonce ?? undefined}
      dangerouslySetInnerHTML={{ __html: THEME_BOOTSTRAP_SCRIPT }}
    />
  );
}
