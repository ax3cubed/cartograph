"use client";

// FE-17: Copy link and the exports, on the map's toolbar. A button that can't act says why, in its title and in
// text a screen reader reads with it. Nothing leaves the machine: the link goes to the clipboard, the files to
// the browser's download.
import { Check, Download, Link2 } from "lucide-react";
import { useId, useState } from "react";
import { toast } from "../shell/toast";

interface Export { /** Null when it can be saved; else why not. */ reason: string | null; save: () => Promise<void> }

export interface ShareBarProps {
  /** The text Copy link puts on the clipboard. */
  link: string;
  png: Export;
  svg: Export;
}

export default function ShareBar({ link, png, svg }: ShareBarProps) {
  const id = useId();
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
      toast("Link copied. Paste it into Open link on a machine with the same workspace name.");
    } catch {
      toast("The browser wouldn't copy to the clipboard. Allow clipboard access for this page and try again.");
    }
  };
  const item = (label: string, x: Export, name: string) => (
    <>
      <button type="button" className="btn lm-share" aria-disabled={x.reason ? "true" : undefined} aria-describedby={x.reason ? `${id}-${name}` : undefined} title={x.reason ?? `Save the map as a ${label} file`}
        onClick={() => { if (!x.reason) x.save().catch((e: unknown) => toast(`Couldn't make the file. ${e instanceof Error ? e.message : ""}`.trim())); }}>
        <Download size={14} aria-hidden />{label}
      </button>
      {x.reason && <span id={`${id}-${name}`} className="sh-sr">{x.reason}</span>}
    </>
  );
  return (
    <div className="lm-shares" role="group" aria-label="Share and export">
      <button type="button" className="btn lm-share" onClick={copy}>{copied ? <Check size={14} aria-hidden /> : <Link2 size={14} aria-hidden />}{copied ? "Copied" : "Copy link"}</button>
      {item("PNG", png, "png")}
      {item("SVG", svg, "svg")}
    </div>
  );
}
