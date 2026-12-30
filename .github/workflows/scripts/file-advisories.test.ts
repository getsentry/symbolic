import assert from 'node:assert/strict';
import {describe, it} from 'node:test';

import {fileAdvisories} from './file-advisories.ts';

function finding(id: string) {
  return {
    advisory: {id, title: `${id} title`, description: `${id} description`},
    package: {name: 'example', version: '1.2.3'},
  };
}

function setup(stdout: string, reported: string[] = []) {
  const created: Array<{body: string; title: string}> = [];
  const args = {
    context: {repo: {owner: 'getsentry', repo: 'example'}},
    core: {info: () => {}},
    exec: {getExecOutput: async () => ({stdout})},
    github: {
      rest: {
        issues: {
          create: async (params: {body: string; title: string}) => {
            created.push(params);
            return {data: {html_url: 'https://example.com/1'}};
          },
        },
        search: {
          issuesAndPullRequests: async ({q}: {q: string}) => ({
            data: {total_count: reported.filter(id => q.includes(`"${id}"`)).length},
          }),
        },
      },
    },
  };
  return {args, created};
}

function report(vulnerabilities: object[], warnings: Record<string, object[]> = {}) {
  return JSON.stringify({vulnerabilities: {list: vulnerabilities}, warnings});
}

describe('fileAdvisories', () => {
  it('files one issue per advisory', async () => {
    const {args, created} = setup(
      report([finding('RUSTSEC-1'), finding('RUSTSEC-1')], {
        unmaintained: [finding('RUSTSEC-2')],
      })
    );

    await fileAdvisories(args);

    assert.deepEqual(
      created.map(({title}) => title),
      ['RUSTSEC-1: RUSTSEC-1 title', 'RUSTSEC-2: RUSTSEC-2 title']
    );
    assert.match(created[0].body, /`example` 1\.2\.3/);
  });

  it('skips advisories that are already reported', async () => {
    const {args, created} = setup(report([finding('RUSTSEC-1')]), ['RUSTSEC-1']);

    await fileAdvisories(args);

    assert.deepEqual(created, []);
  });

  it('skips yanked crates', async () => {
    const yanked = {...finding('unused'), advisory: null};
    const {args, created} = setup(report([], {yanked: [yanked]}));

    await fileAdvisories(args);

    assert.deepEqual(created, []);
  });

  it('fails when cargo-audit prints no report', async () => {
    const {args} = setup('');

    await assert.rejects(fileAdvisories(args), SyntaxError);
  });
});
