import type { ViewConfig } from "@/lib/api/list-views";
import type { Doc, DocTypeMeta } from "@/lib/api/types";
import { titleOf } from "@/lib/meta/fields";
import { cn } from "@/lib/utils";
import { CardBody, hueOf, initials } from "./card";

const SIZES = {
  small: "grid-cols-[repeat(auto-fill,minmax(160px,1fr))]",
  medium: "grid-cols-[repeat(auto-fill,minmax(220px,1fr))]",
  large: "grid-cols-[repeat(auto-fill,minmax(300px,1fr))]",
};

const IMAGE = /\.(png|jpe?g|gif|webp|avif|svg)(\?|$)/i;

/** Cards in a grid, each with the record's picture. */
export function GalleryView({ meta, rows, config, onOpen }: { meta: DocTypeMeta; rows: Doc[]; config: ViewConfig; onOpen: (id: string) => void }) {
  const size = config.card_size ?? "medium";
  return (
    <ul className={cn("grid gap-3", SIZES[size])} aria-label="Gallery">
      {rows.map((doc) => {
        const id = String(doc.id);
        const src = config.image_field ? doc[config.image_field] : null;
        const isImageField = meta.fields.find((f) => f.fieldname === config.image_field)?.fieldtype === "AttachImage";
        const image = typeof src === "string" && src && (isImageField || IMAGE.test(src)) ? src : null;
        const title = titleOf(meta, doc);
        return (
          <li key={id}>
            <button
              type="button"
              onClick={() => onOpen(id)}
              className="flex h-full w-full flex-col overflow-hidden rounded-lg border bg-card text-left shadow-xs transition hover:border-primary/40 hover:shadow-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              data-testid="gallery-card"
            >
              {config.image_field && (
                <div className="aspect-[4/3] w-full bg-muted">
                  {image ? (
                    <img src={image} alt="" loading="lazy" className="size-full object-cover" />
                  ) : (
                    <div className={cn("flex size-full items-center justify-center text-2xl font-semibold text-white/90", hueOf(title))}>{initials(title)}</div>
                  )}
                </div>
              )}
              <div className="flex-1 p-3">
                <CardBody meta={meta} doc={doc} fields={config.card_fields ?? []} compact={size === "small"} />
              </div>
            </button>
          </li>
        );
      })}
    </ul>
  );
}
