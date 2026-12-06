/** @type {import('next').NextConfig} */
const config = {
  // plain files, so the site can be put on any host
  output: "export",
  images: { unoptimized: true },
  trailingSlash: true,
};

export default config;
