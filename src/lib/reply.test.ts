import { describe, expect, it } from "vitest";
import type { Account, MessageDetail } from "./ipc";
import { buildReply, forwardSubject, hiddenDelivery, replySubject } from "./reply";

const account: Account = {
  id: "a1",
  email: "me@example.com",
  displayName: "Me",
  provider: "custom",
  authType: "password",
  username: "me@example.com",
  imap: { host: "i", port: 993, security: "tls" },
  smtp: { host: "s", port: 465, security: "tls" },
  color: "#000",
  sentSavedByServer: false,
  isGmail: false,
  aliases: [],
  status: "idle",
  statusError: null,
};

const labels = {
  wrote: "On {{date}}, {{sender}} wrote:",
  forwarded: "---------- Forwarded message ----------",
  from: "From",
  date: "Date",
  subject: "Subject",
  to: "To",
  cc: "Cc",
};

function message(over: Partial<MessageDetail> = {}): MessageDetail {
  return {
    id: 7,
    accountId: "a1",
    folderId: 1,
    threadKey: "root@x",
    from: { name: "Anna", email: "anna@example.org" },
    to: [{ name: "Me", email: "me@example.com" }, { name: null, email: "bob@example.org" }],
    cc: [{ name: null, email: "carol@example.org" }, { name: null, email: "ME@example.com" }],
    replyTo: [],
    deliveredTo: null,
    subject: "Quarterly report",
    date: 1772530920,
    seen: true,
    flagged: false,
    answered: false,
    hasAttachments: false,
    preview: "",
    threadCount: 1,
    messageId: "m2@x",
    references: ["root@x"],
    text: "Hello\n> earlier\nBye",
    html: null,
    hasRemoteContent: false,
    remoteAllowed: false,
    attachments: [],
    unsubscribe: null,
    ...over,
  };
}

const date = () => "3 Mar 2026";

describe("hidden delivery", () => {
  const other = [{ name: null, email: "bob@example.org" }];
  const aliased = { ...account, aliases: [{ name: null, email: "alias@example.net" }] };
  const bcc = message({ to: other, cc: [], deliveredTo: "alias@example.net" });

  it("names the delivery address when no own address is in To or Cc", () => {
    expect(hiddenDelivery(bcc, [aliased])).toBe("alias@example.net");
  });

  it("stays quiet when any own address is named, whatever it was delivered to", () => {
    for (const named of [{ to: [{ name: null, email: "ME@example.com" }] }, { cc: [{ name: null, email: "alias@example.net" }] }])
      expect(hiddenDelivery({ ...bcc, ...named }, [aliased])).toBeNull();
  });

  it("stays quiet for own mail and without a delivery header", () => {
    expect(hiddenDelivery({ ...bcc, from: { name: null, email: "me@example.com" } }, [aliased])).toBeNull();
    expect(hiddenDelivery({ ...bcc, deliveredTo: null }, [aliased])).toBeNull();
  });
});

describe("subjects", () => {
  it("does not stack prefixes", () => {
    expect(replySubject("Re: AW: Hi")).toBe("Re: Hi");
    expect(replySubject("Hi")).toBe("Re: Hi");
    expect(forwardSubject("Fwd: WG: Hi")).toBe("Fwd: Hi");
  });
});

describe("buildReply", () => {
  it("replies to the sender with threading headers and a quote", () => {
    const d = buildReply("reply", message(), account, ["me@example.com"], labels, date);
    expect(d.to).toEqual([{ name: "Anna", email: "anna@example.org" }]);
    expect(d.cc).toEqual([]);
    expect(d.subject).toBe("Re: Quarterly report");
    expect(d.inReplyTo).toBe("m2@x");
    expect(d.references).toEqual(["root@x", "m2@x"]);
    expect(d.replyToMessageId).toBe(7);
    expect(d.body).toContain("On 3 Mar 2026, Anna <anna@example.org> wrote:");
    expect(d.body).toContain("> Hello\n>> earlier\n> Bye");
  });

  it("prefers Reply-To", () => {
    const d = buildReply("reply", message({ replyTo: [{ name: null, email: "list@example.org" }] }), account, [], labels, date);
    expect(d.to.map((a) => a.email)).toEqual(["list@example.org"]);
  });

  it("reply all keeps everyone except me, without duplicates", () => {
    const d = buildReply("replyAll", message(), account, ["me@example.com"], labels, date);
    expect(d.to.map((a) => a.email)).toEqual(["anna@example.org"]);
    expect(d.cc.map((a) => a.email)).toEqual(["bob@example.org", "carol@example.org"]);
  });

  it("replying to my own sent message goes to its recipients", () => {
    const sent = message({
      from: { name: "Me", email: "me@example.com" },
      to: [{ name: null, email: "anna@example.org" }],
      cc: [{ name: null, email: "carol@example.org" }],
    });
    const d = buildReply("replyAll", sent, account, ["me@example.com"], labels, date);
    expect(d.to.map((a) => a.email)).toEqual(["anna@example.org"]);
    expect(d.cc.map((a) => a.email)).toEqual(["carol@example.org"]);
  });

  it("answers from the alias the message went to", () => {
    const aliased = { ...account, aliases: [{ name: "Old Me", email: "old@gmail.example" }] };
    const toAlias = message({
      to: [{ name: null, email: "OLD@gmail.example" }],
      cc: [{ name: null, email: "carol@example.org" }],
    });
    const d = buildReply("replyAll", toAlias, aliased, ["me@example.com"], labels, date);
    expect(d.fromEmail).toBe("old@gmail.example");
    expect(d.to.map((a) => a.email)).toEqual(["anna@example.org"]);
    expect(d.cc.map((a) => a.email)).toEqual(["carol@example.org"]);
    expect(buildReply("forward", toAlias, aliased, [], labels, date).fromEmail).toBe("old@gmail.example");

    // Mail to the own address, or sent from it, stays with the account's address.
    expect(buildReply("reply", message(), aliased, [], labels, date).fromEmail).toBeUndefined();
    const sentFromAlias = message({ from: { name: null, email: "old@gmail.example" }, to: [{ name: null, email: "anna@example.org" }] });
    const d2 = buildReply("reply", sentFromAlias, aliased, [], labels, date);
    expect(d2.fromEmail).toBe("old@gmail.example");
    expect(d2.to.map((a) => a.email)).toEqual(["anna@example.org"]);
  });

  it("forward has no recipients and keeps attachments", () => {
    const d = buildReply("forward", message(), account, [], labels, date);
    expect(d.to).toEqual([]);
    expect(d.subject).toBe("Fwd: Quarterly report");
    expect(d.forwardFromMessageId).toBe(7);
    expect(d.inReplyTo).toBeUndefined();
    expect(d.body).toContain("---------- Forwarded message ----------\nFrom: Anna <anna@example.org>");
    expect(d.body).toContain("Cc: carol@example.org, ME@example.com");
  });
});
