export const fixtureTotpKey = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

// QR modules for the fixture key with issuer Braid and account label fixture.
const rows = `
1fc7de9b7f 1057927a41 175c33b05d 1755ab8b5d 174e936f5d 104d341941 1fd555557f 12d25f00
105324a0ce e1ec13746 1a7500fb93 39db470a9 ecdc601ed ea58bea00 4f4994a19 31cbfd58e
19f110220e 1d330c31f6 12446b4e25 c3e4214b2 18d42c7ffe 1a23566694 d6a459e81 1706f169da
12e9fe6fd1 1c86d27e74 147fc6e3df 1284601241 137f043df3 185fe319 1fca52f557 104bfe771b
1748912bf6 174657b2c0 174d3e7525 104f4c41c5 1fd1aa271d
`.trim().split(/\s+/);
const modules = rows.map((line, y) => [...Number.parseInt(line, 16).toString(2).padStart(rows.length, "0")]
  .map((bit, x) => bit === "1" ? `M${x} ${y}h1v1h-1z` : "").join("")).join("");
const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-4 -4 45 45" shape-rendering="crispEdges"><path fill="white" d="M-4 -4h45v45h-45z"/><path d="${modules}"/></svg>`;
export const fixtureTotpQr = `data:image/svg+xml,${encodeURIComponent(svg)}`;
