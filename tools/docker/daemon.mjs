// Docker for the cluster tests: the daemon is started when it is not
// running, and the three-node cluster is brought up when it is not there,
// so the test scripts run from a cold machine.
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const compose = fileURLToPath(new URL('./compose.yaml', import.meta.url));
const run = (program, args, timeout = 60000) => spawnSync(program, args, { encoding: 'utf8', timeout, stdio: ['ignore', 'pipe', 'pipe'] });
const answers = () => run('docker', ['info', '--format', '{{.ServerVersion}}'], 20000).status === 0;
const sleep = ms => new Promise(r => setTimeout(r, ms));

/// Makes sure the Docker daemon answers, starting it if it does not:
/// Docker Desktop through its own command (`docker desktop start`), a
/// Linux service through systemd. Throws when Docker is not installed or
/// does not come up.
export async function ensureDocker(seconds = 180) {
  if (run('docker', ['--version'], 20000).status !== 0) {
    throw new Error('docker is not installed (or not on the PATH)');
  }
  if (answers()) return false;
  console.log('the Docker daemon is not running: starting it');
  // Docker Desktop (Windows, macOS, Linux): its command waits for the engine.
  const desktop = run('docker', ['desktop', 'start'], seconds * 1000);
  if (desktop.status !== 0 && process.platform === 'linux') {
    // A Linux engine under systemd (needs the rights to start a service).
    const service = run('systemctl', ['start', 'docker'], 60000);
    if (service.status !== 0) run('sudo', ['-n', 'systemctl', 'start', 'docker'], 60000);
  }
  const deadline = Date.now() + seconds * 1000;
  while (Date.now() < deadline) {
    if (answers()) {
      console.log('the Docker daemon answers');
      return true;
    }
    await sleep(2000);
  }
  throw new Error(`the Docker daemon did not start within ${seconds}s (${(desktop.stderr || desktop.stdout || '').trim().slice(0, 200)})`);
}

/// Makes sure the three nodes of compose.yaml are running, building the
/// image when it is missing (`build`: always, to pick up source changes).
/// The image is built profile-guided, as a release is, so the tests run
/// what ships; `plain`: without the profile (a third of the build).
export async function ensureCluster({ build = false, plain = false } = {}) {
  await ensureDocker();
  const running = run('docker', ['ps', '--filter', 'name=saltydb-cluster-node', '--format', '{{.Names}}']).stdout.split('\n').filter(Boolean).length;
  if (running === 3 && !build) return;
  console.log(build ? 'building the image and starting the cluster' : 'starting the cluster');
  // A new build starts from empty data: what another build wrote may be
  // something this one cannot go on from (a build that broke the cluster
  // left it broken for every run after, however sound their own build).
  if (build) removeCluster();
  const args = ['compose', '-f', compose, 'up', '-d'];
  if (build) args.push('--build');
  execFileSync('docker', args, { stdio: ['ignore', 'ignore', 'inherit'], timeout: 60 * 60000, env: { ...process.env, SALTYDB_PGO: plain ? '0' : (process.env.SALTYDB_PGO ?? '1') } });
}

/// Removes the cluster and its data.
export function removeCluster() {
  run('docker', ['compose', '-f', compose, 'down', '-v'], 120000);
}
