export function SeedEmblem({ className = "h-5 w-5" }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      className={className}
      aria-hidden="true"
    >
      {/* Minimalist geometric seed & sprout mark */}
      <path
        d="M12 20V11"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
      />
      <path
        d="M12 12C12 8.2 14.8 5.2 19 5C18.8 9.2 15.8 12 12 12Z"
        fill="currentColor"
        fillOpacity="0.22"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinejoin="round"
      />
      <path
        d="M12 14.5C12 11.4 9.6 9 6 8.8C6.2 12.4 8.6 14.5 12 14.5Z"
        fill="currentColor"
        fillOpacity="0.14"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinejoin="round"
      />
      <circle cx="12" cy="19.5" r="1.5" fill="currentColor" />
    </svg>
  );
}
