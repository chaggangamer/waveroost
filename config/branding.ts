/**
 * Branding configuration — the single source of truth for product identity.
 *
 * Per charter §1: changing branding must never require rewriting core
 * application code. Application logic must read identity from here (or from
 * the build-time constants derived from it) and nowhere else.
 */
import brandMarkUrl from "../brand/logo-mark.svg";

export const branding = {
  /** Full product name shown in UI and installers. */
  productName: "Waveroost",
  /** Short display name. */
  shortName: "Waveroost",
  /** One-line product description used in app stores and README. */
  description:
    "An original, open-source, local-first desktop music player.",
  /** Bundled square mark used by the sidebar and as the icon source. */
  logo: brandMarkUrl,
  /** Same bundled source; platform icon variants are generated separately. */
  icon: brandMarkUrl,
  /** Steel-blue accent from the design tokens. */
  accent: "#3D63B8",
  /** Stable package and app-data identifier. */
  packageName: "dev.waveroost.desktop",
  /** Custom URL protocol for deep links. */
  protocolName: "waveroost",
} as const;

