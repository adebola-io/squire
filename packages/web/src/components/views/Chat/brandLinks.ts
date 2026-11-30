interface BrandLink {
  /** Basename of the mark in `public/brand`. */
  id: string;
  /** Hosts that belong to the service. A subdomain of one of them matches too. */
  hosts: readonly string[];
  /** Whether the mark draws too dark for a dark page, and ships a `-dark` variant. */
  dark: boolean;
}

/**
 * Services whose mark sits beside a link to them. Light and dark marks come from the plugins repo
 * wherever that service is a plugin, so a link wears the same mark as the actions that serve it.
 */
const brands: readonly BrandLink[] = [
  { id: "github", hosts: ["github.com"], dark: true },
  // Covers the docs and the dashboard too, since a subdomain of a listed host matches.
  { id: "cloudflare", hosts: ["cloudflare.com"], dark: false },
  { id: "gitlab", hosts: ["gitlab.com"], dark: false },
  { id: "nimbble", hosts: ["nimbble.team"], dark: false },
  { id: "qadence", hosts: ["useqadence.com"], dark: true },
  { id: "notion", hosts: ["notion.so", "notion.site"], dark: true },
  { id: "figma", hosts: ["figma.com"], dark: false },
  { id: "gmail", hosts: ["gmail.com", "mail.google.com"], dark: false },
  { id: "google-docs", hosts: ["docs.google.com"], dark: false },
  { id: "google-slides", hosts: ["slides.google.com"], dark: false },
  { id: "youtube", hosts: ["youtube.com", "youtu.be"], dark: false },
  { id: "dropbox", hosts: ["dropbox.com"], dark: false },
  { id: "box", hosts: ["box.com"], dark: false },
  { id: "bluesky", hosts: ["bsky.app", "bsky.social"], dark: false },
];

const byHost = new Map<string, BrandLink>();
for (const brand of brands) {
  for (const host of brand.hosts) byHost.set(host, brand);
}

/** The mark to show beside a link. */
export interface BrandTarget {
  id: string;
  dark: boolean;
}

/** The mark for a link's destination, or null when the service has none. */
export function brandForHref(href: string): BrandTarget | null {
  let url: URL;
  try {
    url = new URL(href);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") return null;

  // Try the host itself, then each parent domain, so any subdomain of a service matches.
  const labels = url.hostname
    .toLowerCase()
    .replace(/^www\./, "")
    .split(".");
  for (let index = 0; index <= labels.length - 2; index += 1) {
    const brand = byHost.get(labels.slice(index).join("."));
    if (brand) return { id: brand.id, dark: brand.dark };
  }
  return null;
}
