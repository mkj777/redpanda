import "./icons.css";

const artwork = {
  download: (
    <>
      <path className="download-tray" d="M4.8 18.5v1.3a4 4 0 0 0 4 4h10.4a4 4 0 0 0 4-4v-1.3" />
      <rect className="download-letter" x="4.6" y="6.8" width="18.8" height="15.4" rx="3.7" pathLength="1" />
      <g className="download-orbit">
        <circle className="download-trail" cx="14" cy="14" r="13" pathLength="1" strokeWidth="1.25" />
        <g className="download-flight">
          <path className="download-stem" d="M14 4.4v11.2" />
          <path className="download-tip" d="m8.7 11 3.7 4.5a2.1 2.1 0 0 0 3.2 0l3.7-4.5" />
        </g>
      </g>
    </>
  ),
  inbox: (
    <g className="glyph-main">
      <rect x="4.7" y="6.6" width="18.6" height="14.8" rx="4" />
      <path d="m6.3 9 5.3 4.6a3.7 3.7 0 0 0 4.8 0L21.7 9" />
    </g>
  ),
  preview: (
    <>
      <path className="glyph-side" d="M9.5 8.9V7.7a3.6 3.6 0 0 1 3.6-3.6h7.2a3.6 3.6 0 0 1 3.6 3.6v7.2a3.6 3.6 0 0 1-3.6 3.6h-1.6" />
      <g className="glyph-main">
        <rect x="4.1" y="9.5" width="14.4" height="14.4" rx="3.6" />
        <circle cx="8.7" cy="14" r="1.25" fill="currentColor" stroke="none" />
        <path d="m4.4 20.1 3-2.2a1.8 1.8 0 0 1 2.1 0l1.2.9 1.9-2.1a1.9 1.9 0 0 1 2.7 0l3.1 3.2" />
      </g>
    </>
  ),
  close: (
    <>
      <circle className="glyph-side" cx="14" cy="14" r="9.1" />
      <path className="glyph-main" d="M10.5 10.1q1.5 2.1 3.5 3.9t3.5 3.9m0-7.8q-1.5 2.1-3.5 3.9t-3.5 3.9" />
    </>
  ),
};

export function ActionIcon({ name }: { name: keyof typeof artwork }) {
  return (
    <svg
      className={`action-icon icon-${name}`}
      viewBox="0 0 28 28"
      width="26"
      height="26"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.45"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {artwork[name]}
    </svg>
  );
}
