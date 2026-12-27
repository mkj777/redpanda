import "./icons.css";

const artwork = {
  download: (
    <>
      <g className="glyph-main">
        <rect x="7.5" y="3.7" width="13" height="9.5" rx="3" />
        <path d="m8.6 5.2 3.8 3.1a2.5 2.5 0 0 0 3.2 0l3.8-3.1" />
      </g>
      <path className="glyph-side" d="M4.6 17.4v2a4 4 0 0 0 4 4h10.8a4 4 0 0 0 4-4v-2" />
    </>
  ),
  inbox: (
    <>
      <g className="glyph-main">
        <path d="M9.3 14.8V7a2.8 2.8 0 0 1 2.8-2.8h3.8A2.8 2.8 0 0 1 18.7 7v7.8" />
        <path d="M12.5 8.5h3" />
      </g>
      <g className="glyph-side">
        <path d="m4.5 13.8 4.7-3m9.6 0 4.7 3" />
        <path d="M4.5 13.8v5.5a4.3 4.3 0 0 0 4.3 4.3h10.4a4.3 4.3 0 0 0 4.3-4.3v-5.5l-7.7 4.1a3.8 3.8 0 0 1-3.6 0z" />
      </g>
    </>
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
