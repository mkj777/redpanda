/** Sign-in for organizations on Microsoft 365, whose IT decides which mail apps their people can use. */

const SCOPES = [
  "https://outlook.office.com/IMAP.AccessAsUser.All",
  "https://outlook.office.com/SMTP.Send",
  "offline_access",
  "openid",
  "email",
];

/** The form Microsoft gives client IDs. */
export function isClientId(s: string): boolean {
  return /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(s.trim());
}

/** The page where an administrator approves the app for the whole organization. */
export function adminConsentUrl(email: string, clientId: string): string {
  const domain = email.trim().split("@").pop()!.toLowerCase();
  const params = new URLSearchParams({
    client_id: clientId.trim(),
    scope: SCOPES.join(" "),
    redirect_uri: "http://localhost",
  });
  return `https://login.microsoftonline.com/${encodeURIComponent(domain)}/v2.0/adminconsent?${params.toString().replace(/\+/g, "%20")}`;
}
