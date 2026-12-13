import { useEffect } from "react";
import { createPortal } from "react-dom";

/** Full-window preview for an inline image; click or Escape closes it. */
export function ImageLightbox({
  src,
  alt,
  onClose,
}: {
  src: string;
  alt: string;
  onClose: () => void;
}) {
  const dialog = document.querySelector<HTMLDialogElement>("dialog:modal");
  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.key !== "Escape") return;
      if (dialog) {
        event.preventDefault();
        event.stopPropagation();
      }
      onClose();
    }
    if (dialog) {
      dialog.addEventListener("keydown", onKeyDown, true);
      return () => dialog.removeEventListener("keydown", onKeyDown, true);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [dialog, onClose]);

  return createPortal(
    <div className="modal-backdrop image-preview-backdrop" onClick={onClose}>
      <figure
        className="image-preview"
        role="dialog"
        aria-modal="true"
        aria-label={`Image preview: ${alt}`}
      >
        <img src={src} alt={alt} />
        <figcaption>{alt}</figcaption>
      </figure>
    </div>,
    dialog ?? document.body,
  );
}
