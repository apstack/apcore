/** The declaration and registration generation owned by a typed handle. */
export interface BoundDeclaration {
  readonly module: object;
  readonly isCurrent: () => boolean;
}
