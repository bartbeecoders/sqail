import { useEffect, useState } from "react";

/**
 * The current release, as written to /releases/current.json by the release
 * workflow next to the files it uploads. Read at runtime so the portal never
 * needs a rebuild to show a new version.
 */
export interface Release {
  version: string;
  date: string;
  files: string[];
  /** File name → SHA-256 (hex) of each file in SHA256SUMS; absent in older files. */
  sha256?: Record<string, string>;
}

export interface ReleaseFiles {
  linuxTar?: string;
  windowsMsi?: string;
  windowsZip?: string;
}

export function releaseFiles(release: Release | null): ReleaseFiles {
  const find = (suffix: string) => release?.files.find((f) => f.endsWith(suffix));
  return {
    linuxTar: find("-linux-x86_64.tar.gz"),
    windowsMsi: find("-windows-x64.msi"),
    windowsZip: find("-windows-x64.zip"),
  };
}

const CURRENT = "/releases/current.json";
/** Written by the nightly workflow, next to that build's files. */
const NIGHTLY = "/releases/nightly/nightly.json";

const cached = new Map<string, Promise<Release | null>>();

function load(url: string): Promise<Release | null> {
  let release = cached.get(url);
  if (!release) {
    release = fetch(url, { cache: "no-cache" })
      .then((r) => (r.ok ? (r.json() as Promise<Release>) : null))
      .then((r) => (r && typeof r.version === "string" && Array.isArray(r.files) ? r : null))
      .catch(() => null);
    cached.set(url, release);
  }
  return release;
}

function useReleaseFrom(url: string): Release | null | undefined {
  const [release, setRelease] = useState<Release | null | undefined>(undefined);
  useEffect(() => {
    let live = true;
    load(url).then((r) => live && setRelease(r));
    return () => {
      live = false;
    };
  }, [url]);
  return release;
}

/** `undefined` while loading, `null` when no release is published. */
export const useRelease = () => useReleaseFrom(CURRENT);

/** The latest nightly build, unless a release came after it. */
export function useNightly(): Release | null | undefined {
  const release = useRelease();
  const nightly = useReleaseFrom(NIGHTLY);
  // Dates are ISO days. On the day of a release, only a nightly named after it is newer.
  const outdated =
    nightly &&
    release &&
    (nightly.date < release.date ||
      (nightly.date === release.date && !nightly.version.startsWith(`${release.version}-`)));
  return outdated ? null : nightly;
}
