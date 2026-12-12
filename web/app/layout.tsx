import type { Metadata, Viewport } from "next";
import "./globals.css";

// what a link to the site shows in a chat or a feed: the name, one line, and a picture of the
// first screen (public/og.png, drawn from the page itself at 1200 by 630)
const title = "Ibexx: a coding agent harness for long sessions and for climbing to a goal";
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
    <html lang="en">
      <body>{children}</body>
    </html>
  );
}
