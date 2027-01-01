import type { Metadata } from "next";
import { generateSEO } from "@/lib/seo";
import ParishCaseClient from "./ParishCaseClient";

export async function generateMetadata({
  params,
}: {
  params: Promise<{ id: string }>;
}): Promise<Metadata> {
  const { id } = await params;
  // Deliberately generic.  Titles and descriptions are readable without a
  // login (search results, link previews), so no name or charge goes here.
  return generateSEO({
    title: "Parish Court Case",
    description: "View a Jamaican Parish Court case record on CourtWatch JA.",
    path: `/parish-court/${id}`,
  });
}

export default async function ParishCasePage({
  params: _params,
}: {
  params: Promise<{ id: string }>;
}) {
  return <ParishCaseClient />;
}
