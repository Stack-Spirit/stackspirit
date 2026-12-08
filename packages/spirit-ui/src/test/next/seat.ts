import { screen, waitFor } from "@testing-library/react";
import { expect } from "vitest";
import type { UserEvent } from "@testing-library/user-event";

/** Opens the composer seat and descends into the nested Model list. */
export async function openModelList(user: UserEvent) {
  await waitFor(() => expect(screen.getByTestId("composer-model")).toBeEnabled());
  await user.click(screen.getByTestId("composer-model"));
  await user.click(await screen.findByTestId("composer-row-model"));
}

/** Opens the composer seat and descends into one row (`harness`, `model`, `reasoning`). */
export async function openSeatRow(user: UserEvent, row: "harness" | "model" | "reasoning") {
  await waitFor(() => expect(screen.getByTestId("composer-model")).toBeEnabled());
  await user.click(screen.getByTestId("composer-model"));
  await user.click(await screen.findByTestId(`composer-row-${row}`));
}
