import { create } from "zustand";
import { persist } from "zustand/middleware";

export type Language = "system" | "en" | "de";
export type Theme = "system" | "light" | "dark";
/** How mails of one sender show in the dark app; without one, as they were sent. */
export type Look = "light" | "dark";
/** How mails show in the dark app unless a sender has a look of its own. */
export type MailLook = "asSent" | Look;

interface SettingsState {
  language: Language;
  theme: Theme;
  threads: boolean;
  /** Load external images without asking, except in Junk. */
  autoLoadImages: boolean;
  mailLook: MailLook;
  /** Chosen per sender address, in lower case. */
  looks: Record<string, MailLook>;
  setLanguage: (l: Language) => void;
  setTheme: (t: Theme) => void;
  setThreads: (v: boolean) => void;
  setAutoLoadImages: (v: boolean) => void;
  setMailLook: (look: MailLook) => void;
  setLook: (sender: string, look: MailLook) => void;
  /** Drops the sender's own choice, the setting for all mails applies again. */
  clearLook: (sender: string) => void;
}

export const useSettings = create<SettingsState>()(
  persist(
    (set) => ({
      language: "system",
      theme: "system",
      threads: true,
      autoLoadImages: false,
      mailLook: "asSent",
      looks: {},
      setLanguage: (language) => set({ language }),
      setTheme: (theme) => set({ theme }),
      setThreads: (threads) => set({ threads }),
      setAutoLoadImages: (autoLoadImages) => set({ autoLoadImages }),
      setMailLook: (mailLook) => set({ mailLook }),
      setLook: (sender, look) => set((s) => ({ looks: { ...s.looks, [sender.toLowerCase()]: look } })),
      clearLook: (sender) =>
        set((s) => {
          const looks = { ...s.looks };
          delete looks[sender.toLowerCase()];
          return { looks };
        }),
    }),
    { name: "redpanda-settings" },
  ),
);

/** The look of a sender's mails: the sender's own choice first, else the one from the settings.
 * Undefined shows them as they were sent. */
export function lookFor(looks: Record<string, MailLook>, mailLook: MailLook, sender: string): Look | undefined {
  const look = looks[sender.toLowerCase()] ?? mailLook;
  return look === "asSent" ? undefined : look;
}

export function useLook(sender: string) {
  return useSettings((s) => lookFor(s.looks, s.mailLook, sender));
}
