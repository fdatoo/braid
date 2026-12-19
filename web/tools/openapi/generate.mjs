import { writeFile } from "node:fs/promises";
import { text } from "node:stream/consumers";
import openapiTS, { astToString, COMMENT_HEADER } from "openapi-typescript";

const document = await text(process.stdin);
const types = COMMENT_HEADER + astToString(await openapiTS(JSON.parse(document)));
await writeFile(new URL("../../src/api/openapi.json", import.meta.url), document);
await writeFile(new URL("../../src/api/schema.ts", import.meta.url), types);
