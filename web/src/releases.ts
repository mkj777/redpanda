import { useEffect, useState, useSyncExternalStore } from "react";

export const REPO = "https://github.com/mkj777/redpanda";
export const LATEST = `${REPO}/releases/latest`;
const API = "https://api.github.com/repos/mkj777/redpanda/releases/latest";

const suffixes = { windows: "_x64-setup.exe", mac: "_universal.dmg" };
type Platform = keyof typeof suffixes;
type Installers = Partial<Record<Platform, string>>;

function desktopPlatform({ userAgent, maxTouchPoints }: Navigator): Platform | undefined {
  if (/Mobile/i.test(userAgent)) return;
  if (/Windows NT/i.test(userAgent)) return "windows";
  // iPadOS desktop browsing can report the same user agent as macOS.
  if (/Macintosh/i.test(userAgent) && maxTouchPoints <= 1) return "mac";
}

const never = () => () => {};

/** Unknown in the prerendered page, known as soon as the browser takes over. */
export function usePlatform() {
  return useSyncExternalStore(never, () => desktopPlatform(navigator), () => undefined);
}

function installer(assets: unknown[], suffix: string): string | undefined {
  for (const asset of assets) {
    if (!asset || typeof asset !== "object") continue;
    const { name, browser_download_url: href } = asset as Record<string, unknown>;
    if (typeof name !== "string" || !name.endsWith(suffix) || typeof href !== "string") continue;
    const prefix = `${REPO}/releases/download/`;
    if (href.startsWith(prefix) && href.endsWith(`/${name}`)) return href;
  }
}

export function useInstallers() {
  const [installers, setInstallers] = useState<Installers>({});

  useEffect(() => {
    const controller = new AbortController();
    const timeout = window.setTimeout(() => controller.abort(), 5_000);

    async function load() {
      try {
        const response = await fetch(API, { signal: controller.signal });
        if (!response.ok) return;
        const { assets } = await response.json();
        if (!Array.isArray(assets) || controller.signal.aborted) return;
        setInstallers({
          windows: installer(assets, suffixes.windows),
          mac: installer(assets, suffixes.mac),
        });
      } catch {
        // The release link is usable while loading and after any failure.
      } finally {
        window.clearTimeout(timeout);
      }
    }

    void load();
    return () => {
      controller.abort();
      window.clearTimeout(timeout);
    };
  }, []);

  return installers;
}
