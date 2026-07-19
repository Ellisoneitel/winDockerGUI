import type { ReactNode } from "react";
import { X } from "lucide-react";

interface ModalProps {
  title: string;
  children: ReactNode;
  onClose?: () => void;
  actions?: ReactNode;
  danger?: boolean;
}

export function Modal({ title, children, onClose, actions, danger }: ModalProps) {
  return (
    <div className="modal-backdrop" role="presentation">
      <section
        className={`modal ${danger ? "modal-danger" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label={title}
      >
        <header className="modal-header">
          <h2>{title}</h2>
          {onClose && (
            <button className="icon-button" onClick={onClose} aria-label="Close">
              <X size={19} />
            </button>
          )}
        </header>
        <div className="modal-content">{children}</div>
        {actions && <footer className="modal-actions">{actions}</footer>}
      </section>
    </div>
  );
}
