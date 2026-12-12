import type { Metadata, Viewport } from "next";
import localFont from "next/font/local";
import "./globals.css";

// the name and the headings are set in Monaspace Xenon, shipped as its makers released it (SIL
// Open Font License: fonts/Monaspace-LICENSE.txt). the file is the app's own, put in public/fonts
// by scripts/sync-demo.mjs. loaded this way it is asked for with the page and kept by the browser
// for good, so a refresh no longer shows the headings in another face for a moment first. the
// faces to fall back on are the system's, named in globals.css
const xenon = localFont({
  src: "../public/fonts/MonaspaceXenon-SemiBold.woff2",
  weight: "600",
  display: "swap",
  variable: "--xenon",
  adjustFontFallback: false,
});

// what a link to the site shows in a chat or a feed: the name, one line, and a picture of the
// first screen (public/og.png, drawn from the page itself at 1200 by 630)
const title = "Ibexx: a coding agent harness built for long sessions and hill-climbing";
const description = "Open-source coding agent harness in Rust. See what the agent is doing, steer it mid-task, revert to any point, and give it a score to climb.";

export const metadata: Metadata = {
  // the address the site is served at, so that the picture's address is a full one
  metadataBase: new URL("https://www.ibexx.dev"),
  title,
  description,
  icons: { icon: "/mark.svg" },
  openGraph: {
    type: "website",
    url: "/",
    siteName: "Ibexx",
    title,
    description,
    images: [{ url: "/og.png", width: 1200, height: 630, alt: "The Ibexx mark on a contour map, with the line: a coding agent harness for long sessions and for climbing to a goal" }],
  },
  twitter: { card: "summary_large_image", title, description, images: ["/og.png"], creator: "@4aykk" },
};

export const viewport: Viewport = {
  width: "device-width",
  initialScale: 1,
  themeColor: "#08090c",
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en" className={xenon.variable}>
      <body>{children}</body>
    </html>
  );
}
