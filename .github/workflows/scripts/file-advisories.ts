interface Advisory {
  description: string;
  id: string;
  title: string;
}

interface Finding {
  // Yanked crates have no advisory.
  advisory: Advisory | null;
  package: {name: string; version: string};
}

interface AuditReport {
  vulnerabilities: {list: Finding[]};
  warnings: Record<string, Finding[]>;
}

interface Repo {
  owner: string;
  repo: string;
}

interface Args {
  context: {repo: Repo};
  core: {info: (message: string) => void};
  exec: {
    getExecOutput: (
      command: string,
      args: string[],
      options: {ignoreReturnCode: boolean}
    ) => Promise<{stdout: string}>;
  };
  github: {
    rest: {
      issues: {
        create: (
          params: Repo & {body: string; title: string}
        ) => Promise<{data: {html_url: string}}>;
      };
      search: {
        issuesAndPullRequests: (params: {
          q: string;
        }) => Promise<{data: {total_count: number}}>;
      };
    };
  };
}

/** Opens one issue for each RustSec advisory that no issue or pull request mentions yet. */
export async function fileAdvisories({github, context, core, exec}: Args) {
  const {owner, repo} = context.repo;

  // cargo-audit exits 1 when it finds vulnerabilities. Any other failure prints no JSON,
  // so the parse throws.
  const {stdout} = await exec.getExecOutput('cargo', ['audit', '--json'], {
    ignoreReturnCode: true,
  });
  const report: AuditReport = JSON.parse(stdout);
  const findings = [
    ...report.vulnerabilities.list,
    ...Object.values(report.warnings).flat(),
  ];

  const seen = new Set<string>();
  for (const {advisory, package: crate} of findings) {
    if (!advisory || seen.has(advisory.id)) {
      continue;
    }
    seen.add(advisory.id);

    const {data: existing} = await github.rest.search.issuesAndPullRequests({
      q: `repo:${owner}/${repo} "${advisory.id}"`,
    });
    if (existing.total_count > 0) {
      core.info(`${advisory.id} already has an issue or pull request`);
      continue;
    }

    const {data: issue} = await github.rest.issues.create({
      owner,
      repo,
      title: `${advisory.id}: ${advisory.title}`,
      body: [
        `Affects \`${crate.name}\` ${crate.version}.`,
        advisory.description,
        `See the [advisory](https://rustsec.org/advisories/${advisory.id}.html) for details.`,
      ].join('\n\n'),
    });
    core.info(`Filed ${issue.html_url}`);
  }
}
