// Small priority queue shared by the viewer worker and its unit tests.
//
// Lower priority values run first: interactive jumps use 0, visible pages 2,
// prefetch 5, text 15 and thumbnails 20.  The queue runs tasks serially and
// lets tasks enqueued while another task is running join the ordering before
// the next task is picked.
export class PriorityQueue {
  constructor() {
    this.jobs = [];
    this.active = false;
  }

  enqueue(task, priority = 5) {
    return new Promise((resolve, reject) => {
      this.jobs.push({ task, priority, resolve, reject });
      this.jobs.sort((left, right) => left.priority - right.priority);
      this.pump();
    });
  }

  async pump() {
    if (this.active) return;
    this.active = true;
    try {
      while (this.jobs.length > 0) {
        const job = this.jobs.shift();
        try {
          job.resolve(await job.task());
        } catch (error) {
          job.reject(error);
        }
      }
    } finally {
      this.active = false;
    }
  }

  stats() {
    return {
      pending: this.jobs.length,
      active: this.active,
      priorities: this.jobs.map((job) => job.priority),
    };
  }
}
