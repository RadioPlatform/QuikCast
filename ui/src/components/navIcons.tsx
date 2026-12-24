import {
  ArrowLeftRight,
  Headphones,
  LayoutList,
  ListVideo,
  RadioTower,
  Server,
} from "lucide-react";
import type { ReactNode } from "react";
import type { Page } from "../lib/router";

/** The filled twin of each menu icon, on Lucide's 24-unit grid and 2-unit line. */
const solid = (shapes: ReactNode) =>
  function Solid() {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="currentColor"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        {shapes}
      </svg>
    );
  };

/** Each page's icon: outlined, and filled while you are on that page. */
export const NAV_ICONS: Record<Page, [typeof Server, () => ReactNode]> = {
  overview: [
    LayoutList,
    solid(
      <>
        <rect width="7" height="7" x="3" y="3" rx="1" />
        <rect width="7" height="7" x="3" y="14" rx="1" />
        <path d="M14 4h7M14 9h7M14 15h7M14 20h7" />
      </>,
    ),
  ],
  mounts: [
    RadioTower,
    solid(
      <>
        <g fill="none">
          <path d="M4.9 16.1C1 12.2 1 5.8 4.9 1.9" />
          <path d="M7.8 4.7a6.14 6.14 0 0 0-.8 7.5" />
          <path d="M16.2 4.8c2 2 2.26 5.11.8 7.47" />
          <path d="M19.1 1.9a9.96 9.96 0 0 1 0 14.1" />
        </g>
        <circle cx="12" cy="9" r="2" />
        <path d="m8 22 4-11 4 11z" />
      </>,
    ),
  ],
  relays: [
    ArrowLeftRight,
    solid(
      <>
        <path d="M9 3 4 7l5 4z" />
        <path d="M9 7h11" />
        <path d="m15 21 5-4-5-4z" />
        <path d="M15 17H4" />
      </>,
    ),
  ],
  hls: [
    ListVideo,
    solid(
      <>
        <path d="M21 5H3M10 12H3M10 19H3" />
        <path d="M15 12.003a1 1 0 0 1 1.517-.859l4.997 2.997a1 1 0 0 1 0 1.718l-4.997 2.997a1 1 0 0 1-1.517-.86z" />
      </>,
    ),
  ],
  listeners: [
    Headphones,
    solid(
      <>
        <path fill="none" d="M3 16v-4a9 9 0 0 1 18 0v4" />
        <rect width="5" height="7" x="3" y="14" rx="2" />
        <rect width="5" height="7" x="16" y="14" rx="2" />
      </>,
    ),
  ],
  system: [
    Server,
    solid(
      // The lights are holes, so they show whatever is behind the icon.
      <path
        stroke="none"
        fillRule="evenodd"
        d="M4 1h16a3 3 0 0 1 3 3v4a3 3 0 0 1-3 3H4a3 3 0 0 1-3-3V4a3 3 0 0 1 3-3zm2.5 3.4a1.6 1.6 0 1 0 0 3.2 1.6 1.6 0 0 0 0-3.2zM4 13h16a3 3 0 0 1 3 3v4a3 3 0 0 1-3 3H4a3 3 0 0 1-3-3v-4a3 3 0 0 1 3-3zm2.5 3.4a1.6 1.6 0 1 0 0 3.2 1.6 1.6 0 0 0 0-3.2z"
      />,
    ),
  ],
};
