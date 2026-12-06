import type { Metadata, Viewport } from "next";
import "./globals.css";

export const metadata: Metadata = {
  title: "Ibexx: a coding agent harness built for hill-climbing",
  description:
    "An open-source coding agent harness in Rust, with a command line and a desktop app. It asks before it runs a command, takes a save point before every change, and in climb mode keeps a change only if the score goes up.",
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
