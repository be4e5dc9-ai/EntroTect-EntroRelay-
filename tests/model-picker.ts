import type { Page } from '@playwright/test';

export async function chooseModel(page: Page, id: string) {
  await page.getByRole('button', { name: '选择模型', exact: true }).click();
  const menu = page.getByRole('dialog', { name: '选择模型' });
  await menu.getByRole('textbox', { name: '搜索模型' }).fill(id);
  await menu.locator(`.model-choice[data-model="${id}"]`).click();
}
