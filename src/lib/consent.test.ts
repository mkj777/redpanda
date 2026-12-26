import { describe, expect, it } from "vitest";
import { adminConsentUrl, isClientId } from "./consent";

const ID = "11111111-2222-3333-4444-555555555555";

describe("isClientId", () => {
  it("accepts only the form Microsoft uses", () => {
    expect(isClientId(` ${ID} `)).toBe(true);
    expect(isClientId("my-app")).toBe(false);
    expect(isClientId("")).toBe(false);
  });
});

describe("adminConsentUrl", () => {
  it("names the organization and the app, but not the person", () => {
    const text = adminConsentUrl("Ada.L@Stud.example.edu", ID);
    const url = new URL(text);
    expect(url.pathname).toBe("/stud.example.edu/v2.0/adminconsent");
    expect(url.searchParams.get("client_id")).toBe(ID);
    expect(url.searchParams.get("scope")).toContain("IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send");
    expect(text.toLowerCase()).not.toContain("ada");
    expect(text).not.toContain("+");
  });
});
