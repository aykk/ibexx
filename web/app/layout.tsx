import type { Metadata, Viewport } from "next";
import "./globals.css";

export const metadata: Metadata = {
  title: "Ibexx: a coding agent harness you can see, steer and undo",
  description:
    "An open-source agent harness in Rust. Agent telemetry, steering in the middle of a task, a save point before every change, and a climb mode that keeps a change only if it scores better. Command line and desktop app.",
  icons: { icon: "/mark.svg" },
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
