import { NextRequest, NextResponse } from 'next/server';

const REPO = 'Dhruv-Mann/filemind';
const RELEASES_API = `https://api.github.com/repos/${REPO}/releases?per_page=20`;
const RELEASES_PAGE = `https://github.com/${REPO}/releases/latest`;

/** Re-check GitHub for a newer release at most every 5 minutes. */
const CACHE_SECONDS = 300;

type Platform = 'windows' | 'mac';

/** Asset name patterns in order of preference for each platform. */
const ASSET_PATTERNS: Record<Platform, RegExp[]> = {
  // NSIS installer first (what the site advertises as the ".exe"), MSI as a fallback.
  windows: [/-setup\.exe$/i, /\.exe$/i, /\.msi$/i],
  mac: [/universal\.dmg$/i, /\.dmg$/i],
};

interface GitHubAsset {
  name: string;
  browser_download_url: string;
  state?: string;
}

interface GitHubRelease {
  draft: boolean;
  prerelease: boolean;
  assets: GitHubAsset[];
}

async function findLatestAssetUrl(platform: Platform): Promise<string | null> {
  const headers: Record<string, string> = {
    Accept: 'application/vnd.github+json',
    'User-Agent': 'filemind-website',
  };
  // Optional: raises the GitHub API rate limit from 60 to 5,000 requests/hour.
  if (process.env.GITHUB_TOKEN) {
    headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  }

  const res = await fetch(RELEASES_API, { headers, next: { revalidate: CACHE_SECONDS } });
  if (!res.ok) return null;

  const releases = (await res.json()) as GitHubRelease[];
  if (!Array.isArray(releases)) return null;

  // GitHub returns newest first. A release whose installer for this platform has not been
  // uploaded yet (CI still running) is skipped, so users fall back to the previous one.
  for (const release of releases) {
    if (release.draft || release.prerelease) continue;
    const assets = (release.assets ?? []).filter((a) => !a.state || a.state === 'uploaded');
    for (const pattern of ASSET_PATTERNS[platform]) {
      const asset = assets.find((a) => pattern.test(a.name));
      if (asset) return asset.browser_download_url;
    }
  }
  return null;
}

export async function GET(request: NextRequest) {
  const platform: Platform = request.nextUrl.searchParams.get('platform') === 'mac' ? 'mac' : 'windows';

  let target = RELEASES_PAGE;
  try {
    target = (await findLatestAssetUrl(platform)) ?? RELEASES_PAGE;
  } catch (error) {
    console.error('Failed to resolve latest release asset:', error);
  }

  const response = NextResponse.redirect(target, { status: 302 });
  // Let the CDN cache the redirect briefly; new releases still show up within minutes.
  response.headers.set('Cache-Control', `public, s-maxage=${CACHE_SECONDS}, stale-while-revalidate=60`);
  return response;
}
