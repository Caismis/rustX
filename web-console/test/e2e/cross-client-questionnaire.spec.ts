import { expect, test, type Page } from '@playwright/test';
import { AppServerHost } from '../../../tui/src/app-server/host';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, openEmptySession } from './shell-actions';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost } from './workspace-host';

async function checkSecondTurn(page: Page, terminal: AppServerHost, id: string) {
  const chat = page.getByLabel('Canonical conversation', { exact: true });
  const original = 'Pick a harbor', edited = 'Pick an orchard';
  const answers = ['First decision', 'Revised decision', 'Fresh decision'];
  const nodes: string[] = [];
  async function remember(answer: string) {
    await expect(chat.getByText(answer, { exact: true })).toBeVisible();
    await expect(chat.getByText('Questionnaire continued', { exact: true })).toBeVisible();
    nodes.push((await terminal.readSession(id)).active_node);
  }
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill(original);
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await remember(answers[0]);
  const question = chat.getByRole('article', { name: 'Your message', exact: true }).last();
  await question.getByRole('button', { name: 'Edit message' }).click();
  await question.getByRole('textbox').fill(edited);
  await question.getByRole('button', { name: 'Retry', exact: true }).click();
  await remember(answers[1]);
  await question.getByRole('button', { name: 'Switch to previous message version' }).click();
  await expect(chat.getByText(answers[0], { exact: true })).toBeVisible();
  await chat.getByRole('button', { name: 'Regenerate', exact: true }).last().click();
  await remember(answers[2]);
  expect(new Set(nodes).size).toBe(3);
  const current = await terminal.attach(id);
  expect(current.nodeId).toBe(nodes[2]);
  for (const [i, node] of nodes.entries()) {
    const version = await terminal.openNode(id, node);
    const history = JSON.stringify((await version.transcriptPage()).entries);
    expect(history).toContain('Questionnaire continued');
    expect(history).toContain(i === 1 ? edited : original);
    expect(history).not.toContain(i === 1 ? original : edited);
    expect(answers.filter(answer => history.includes(answer))).toEqual([answers[i]]);
  }
}

for (const sender of ['Web', 'TUI']) {
  test(`${sender} starts a questionnaire and the other client answers once`, async ({ page }) => {
    const fixture = await startDogfood(sender === 'Web' ? 'questionnaire_versions' : 'tui_ask_user_questionnaire');
    const wire = await wireProbe(page);
    let terminal: AppServerHost | undefined;
    let passed = false;
    try {
      await routeWorkspaceHost(page, fixture);
      await page.goto('/');
      await connectRemote(page, fixture.endpoint, fixture.token);
      const id = await openEmptySession(page, fixture, 'Workspace A');
      const prompt = 'choose the visual direction';
      const questionnaire = page.getByRole('region', { name: 'Questionnaire', exact: true });
      if (sender === 'Web') {
        wire.loseNext('turn/start');
        await page.getByRole('textbox', { name: 'Message', exact: true }).fill(prompt);
        await page.getByRole('button', { name: 'Send', exact: true }).click();
        await expect.poll(wire.lost).toBe(1);
      }
      terminal = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
      const session = await terminal.attach(id);
      if (sender === 'Web') {
        await expect.poll(() => session.state.pendingInteractions.length).toBe(1);
        const pending = session.state.pendingInteractions[0];
        await session.respondInteraction(pending.interaction, {
          type: 'questionnaire', response: { type: 'submitted', value: { answers: [
            { question_index: 0, answer: { type: 'option', value: { option_index: 0 } } },
            { question_index: 1, answer: { type: 'options', value: { option_indices: [0] } } },
          ] } },
        });
        await connectRemote(page, fixture.endpoint, fixture.token);
        const submissions = wire.requests.filter(row => row.method === 'turn/start');
        expect(submissions).toHaveLength(1);
        const { target, inputId } = submissions[0].params;
        await expect.poll(() => wire.requests.filter(row => row.method === 'inbound/submissionLookup').map(row => row.params))
          .toEqual([{ target, inputId }]);
      } else {
        await session.startTurn([{ type: 'text', text: prompt }]);
        await questionnaire.getByRole('radio', { name: 'Swiss / Klein blue' }).click();
        await questionnaire.getByRole('checkbox', { name: 'Charts' }).click();
        await questionnaire.getByRole('button', { name: 'Submit', exact: true }).click();
      }
      await expect(page.getByText('Questionnaire continued', { exact: true })).toBeVisible();
      await expect(questionnaire).toHaveCount(0);
      await expect.poll(() => session.state.attempt?.phase.type).toBe('settled');
      expect(session.state.pendingInteractions).toHaveLength(0);
      await page.reload();
      await connectRemote(page, fixture.endpoint, fixture.token);
      await expect(page.getByText('Questionnaire continued', { exact: true })).toBeVisible();
      await expect(page.getByText(prompt, { exact: true })).toHaveCount(1);
      expect(wire.requests.filter(row => row.method === 'turn/start')).toHaveLength(sender === 'Web' ? 1 : 0);
      expect((await fixture.control('requests')).requests).toHaveLength(2);
      if (sender === 'Web') {
        await checkSecondTurn(page, terminal, id);
        expect((await fixture.control('requests')).requests).toHaveLength(5);
      }
      passed = true;
    } finally {
      await terminal?.shutdown();
      await stopDogfoodPage(page, fixture, passed);
    }
  });
}
