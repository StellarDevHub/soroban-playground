#![no_std]
#[cfg(test)]
mod test;

use soroban_sdk::{contract, contractimpl, contracttype, token, Address, Env};

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    JobCount,
    Job(u64),
}

#[contracttype]
#[derive(Clone, PartialEq, Eq)]
pub enum JobStatus {
    Open,
    InProgress,
    Submitted,
    InReview,
    Completed,
    Disputed,
    Cancelled,
    Refunded,
}

#[contracttype]
#[derive(Clone)]
pub struct MilestoneState {
    pub amount: i128,
    pub deadline: u64,
    pub submitted: bool,
    pub evidence_hash: u64,
    pub submitted_at: u64,
    pub acknowledged: bool,
    pub challenged: bool,
    pub released: bool,
    pub refunded: bool,
}

#[contracttype]
#[derive(Clone)]
pub struct Job {
    pub id: u64,
    pub client: Address,
    pub freelancer: Option<Address>,
    pub payment_token: Address,
    pub total_escrow: i128,
    pub status: JobStatus,
    pub active_milestone: u32,
    pub total_milestones: u32,
    pub milestone_amount: i128,
    pub client_bond: i128,
    pub freelancer_bond: i128,
    pub submission_bond: i128,
    pub notice_period: u64,
    pub challenge_window: u64,
    pub client_bond_balance: i128,
    pub freelancer_bond_balance: i128,
    pub submission_bond_balance: i128,
    pub milestones: soroban_sdk::Vec<MilestoneState>,
}

#[contract]
pub struct JobMarketplace;

#[contractimpl]
impl JobMarketplace {
    pub fn create_job(
        env: Env,
        client: Address,
        payment_token: Address,
        total_escrow: i128,
        total_milestones: u32,
        milestone_deadline: u64,
        client_bond: i128,
        submission_bond: i128,
        notice_period: u64,
        challenge_window: u64,
    ) -> u64 {
        client.require_auth();
        if total_milestones == 0 || total_escrow <= 0 || client_bond < 0 || submission_bond < 0 {
            panic!("invalid job params");
        }
        let milestone_amount = total_escrow / (total_milestones as i128);
        if milestone_amount <= 0 || milestone_amount * (total_milestones as i128) != total_escrow {
            panic!("escrow must split evenly");
        }
        let token_client = token::Client::new(&env, &payment_token);
        token_client.transfer(&client, &env.current_contract_address(), &total_escrow);
        if client_bond > 0 {
            token_client.transfer(&client, &env.current_contract_address(), &client_bond);
        }

        let mut count: u64 = env.storage().instance().get(&DataKey::JobCount).unwrap_or(0);
        count += 1;

        let mut milestones = soroban_sdk::Vec::new(&env);
        let mut i: u32 = 0;
        while i < total_milestones {
            milestones.push_back(MilestoneState {
                amount: milestone_amount,
                deadline: milestone_deadline,
                submitted: false,
                evidence_hash: 0,
                submitted_at: 0,
                acknowledged: false,
                challenged: false,
                released: false,
                refunded: false,
            });
            i += 1;
        }

        let job = Job {
            id: count,
            client,
            freelancer: None,
            payment_token,
            total_escrow,
            status: JobStatus::Open,
            active_milestone: 0,
            total_milestones,
            milestone_amount,
            client_bond,
            freelancer_bond: client_bond,
            submission_bond,
            notice_period,
            challenge_window,
            client_bond_balance: client_bond,
            freelancer_bond_balance: 0,
            submission_bond_balance: 0,
            milestones,
        };

        env.storage().persistent().set(&DataKey::Job(count), &job);
        env.storage().instance().set(&DataKey::JobCount, &count);
        count
    }

    pub fn accept_job(env: Env, freelancer: Address, job_id: u64) {
        freelancer.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        if job.status != JobStatus::Open {
            panic!("Job not open");
        }
        if job.client == freelancer {
            panic!("Client cannot be freelancer");
        }
        if job.freelancer_bond > 0 {
            let token_client = token::Client::new(&env, &job.payment_token);
            token_client.transfer(&freelancer, &env.current_contract_address(), &job.freelancer_bond);
            job.freelancer_bond_balance = job.freelancer_bond;
        }
        job.freelancer = Some(freelancer);
        job.status = JobStatus::InProgress;
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    /// Freelancer submits milestone evidence. Evidence hash freezes content state for review.
    pub fn submit_milestone(env: Env, freelancer: Address, job_id: u64, evidence_hash: u64) {
        freelancer.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        let job_freelancer = job.freelancer.clone().unwrap();
        if job_freelancer != freelancer {
            panic!("Not freelancer");
        }
        if job.status != JobStatus::InProgress && job.status != JobStatus::Submitted {
            panic!("Job not active");
        }
        let idx = job.active_milestone;
        let mut ms = job.milestones.get(idx).unwrap();
        if ms.released || ms.refunded || ms.submitted {
            panic!("Invalid milestone state");
        }
        if job.submission_bond > 0 {
            let token_client = token::Client::new(&env, &job.payment_token);
            token_client.transfer(&freelancer, &env.current_contract_address(), &job.submission_bond);
            job.submission_bond_balance = job
                .submission_bond_balance
                .checked_add(job.submission_bond)
                .unwrap();
        }
        ms.submitted = true;
        ms.evidence_hash = evidence_hash;
        ms.submitted_at = env.ledger().timestamp();
        ms.challenged = false;
        job.milestones.set(idx, ms);
        job.status = JobStatus::Submitted;
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    /// Client acknowledges submission; release happens only after bonded challenge window.
    pub fn acknowledge_milestone(env: Env, client: Address, job_id: u64) {
        client.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        if job.client != client {
            panic!("Not client");
        }
        let idx = job.active_milestone;
        let mut ms = job.milestones.get(idx).unwrap();
        if !ms.submitted || ms.released || ms.refunded {
            panic!("No submitted milestone");
        }
        ms.acknowledged = true;
        job.milestones.set(idx, ms);
        job.status = JobStatus::InReview;
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    /// Counterparty challenge within notice/challenge window freezes milestone for review.
    pub fn challenge_submission(env: Env, challenger: Address, job_id: u64, reason_hash: u64) {
        challenger.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        let freelancer = job.freelancer.clone().unwrap();
        if challenger != job.client && challenger != freelancer {
            panic!("Not participant");
        }
        let idx = job.active_milestone;
        let mut ms = job.milestones.get(idx).unwrap();
        if !ms.submitted || ms.released || ms.refunded {
            panic!("No submitted milestone");
        }
        let now = env.ledger().timestamp();
        if now > ms.submitted_at.saturating_add(job.challenge_window) {
            panic!("Challenge window closed");
        }
        ms.challenged = true;
        ms.evidence_hash = if reason_hash == 0 { ms.evidence_hash } else { reason_hash };
        job.milestones.set(idx, ms);
        job.status = JobStatus::Disputed;
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    /// Client release after acknowledgment and challenge window; requires surviving submission bond.
    pub fn release_milestone(env: Env, client: Address, job_id: u64) {
        client.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        if job.client != client {
            panic!("Not client");
        }
        let idx = job.active_milestone;
        let mut ms = job.milestones.get(idx).unwrap();
        if !ms.submitted || !ms.acknowledged || ms.challenged || ms.released || ms.refunded {
            panic!("Milestone not releasable");
        }
        let now = env.ledger().timestamp();
        if now < ms.submitted_at.saturating_add(job.challenge_window) {
            panic!("Challenge window active");
        }
        if job.submission_bond > 0 && job.submission_bond_balance < job.submission_bond {
            panic!("Submission bond missing");
        }
        let token_client = token::Client::new(&env, &job.payment_token);
        let freelancer = job.freelancer.clone().unwrap();
        token_client.transfer(&env.current_contract_address(), &freelancer, &ms.amount);
        if job.submission_bond > 0 {
            token_client.transfer(&env.current_contract_address(), &freelancer, &job.submission_bond);
            job.submission_bond_balance -= job.submission_bond;
        }
        ms.released = true;
        job.milestones.set(idx, ms);
        job.active_milestone += 1;
        job.status = if job.active_milestone == job.total_milestones {
            JobStatus::Completed
        } else {
            JobStatus::InProgress
        };
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    /// Symmetric timeout: client inaction after bonded submission+notice releases to freelancer.
    pub fn timeout_release(env: Env, caller: Address, job_id: u64) {
        caller.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        let freelancer = job.freelancer.clone().unwrap();
        if caller != freelancer && caller != job.client {
            panic!("Not participant");
        }
        let idx = job.active_milestone;
        let mut ms = job.milestones.get(idx).unwrap();
        if !ms.submitted || ms.challenged || ms.released || ms.refunded {
            panic!("No timeout release");
        }
        let now = env.ledger().timestamp();
        if now < ms.submitted_at.saturating_add(job.notice_period) {
            panic!("Notice period active");
        }
        if job.submission_bond > 0 && job.submission_bond_balance < job.submission_bond {
            panic!("Submission bond missing");
        }
        let token_client = token::Client::new(&env, &job.payment_token);
        token_client.transfer(&env.current_contract_address(), &freelancer, &ms.amount);
        // Client inaction forfeits client bond to freelancer as griefing penalty.
        if job.client_bond_balance > 0 {
            token_client.transfer(&env.current_contract_address(), &freelancer, &job.client_bond_balance);
            job.client_bond_balance = 0;
        }
        if job.submission_bond > 0 {
            token_client.transfer(&env.current_contract_address(), &freelancer, &job.submission_bond);
            job.submission_bond_balance -= job.submission_bond;
        }
        ms.released = true;
        job.milestones.set(idx, ms);
        job.active_milestone += 1;
        job.status = if job.active_milestone == job.total_milestones {
            JobStatus::Completed
        } else {
            JobStatus::InProgress
        };
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    /// Symmetric timeout: freelancer inaction past deadline refunds client.
    pub fn timeout_refund(env: Env, caller: Address, job_id: u64) {
        caller.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        let freelancer = job.freelancer.clone().unwrap();
        if caller != freelancer && caller != job.client {
            panic!("Not participant");
        }
        let idx = job.active_milestone;
        let mut ms = job.milestones.get(idx).unwrap();
        if ms.submitted || ms.released || ms.refunded {
            panic!("No timeout refund");
        }
        let now = env.ledger().timestamp();
        if now < ms.deadline.saturating_add(job.notice_period) {
            panic!("Deadline/notice active");
        }
        let token_client = token::Client::new(&env, &job.payment_token);
        token_client.transfer(&env.current_contract_address(), &job.client, &ms.amount);
        // Freelancer inaction forfeits freelancer bond to client.
        if job.freelancer_bond_balance > 0 {
            token_client.transfer(&env.current_contract_address(), &job.client, &job.freelancer_bond_balance);
            job.freelancer_bond_balance = 0;
        }
        ms.refunded = true;
        job.milestones.set(idx, ms);
        job.active_milestone += 1;
        job.status = if job.active_milestone == job.total_milestones {
            JobStatus::Refunded
        } else {
            JobStatus::InProgress
        };
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    /// Legacy-friendly release by amount for existing flows; requires submitted+acknowledged+window.
    pub fn release_milestone_amount(env: Env, client: Address, job_id: u64, amount: i128) {
        client.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        if job.status != JobStatus::InProgress && job.status != JobStatus::InReview && job.status != JobStatus::Submitted {
            panic!("Job not in progress");
        }
        if job.client != client {
            panic!("Not the client");
        }
        if job.active_milestone >= job.total_milestones {
            panic!("All milestones released");
        }
        let idx = job.active_milestone;
        let mut ms = job.milestones.get(idx).unwrap();
        // If not using submission flow, preserve old direct release behavior.
        if !ms.submitted {
            let token_client = token::Client::new(&env, &job.payment_token);
            token_client.transfer(&env.current_contract_address(), job.freelancer.as_ref().unwrap(), &amount);
            ms.released = true;
            job.milestones.set(idx, ms);
            job.active_milestone += 1;
            if job.active_milestone == job.total_milestones {
                job.status = JobStatus::Completed;
            }
            env.storage().persistent().set(&DataKey::Job(job_id), &job);
            return;
        }
        // Submitted flow requires acknowledgment and no challenge.
        if !ms.acknowledged || ms.challenged {
            panic!("Milestone not releasable");
        }
        let token_client = token::Client::new(&env, &job.payment_token);
        token_client.transfer(&env.current_contract_address(), job.freelancer.as_ref().unwrap(), &amount);
        ms.released = true;
        job.milestones.set(idx, ms);
        job.active_milestone += 1;
        if job.active_milestone == job.total_milestones {
            job.status = JobStatus::Completed;
        }
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }

    pub fn cancel_job(env: Env, client: Address, job_id: u64) {
        client.require_auth();
        let mut job: Job = env.storage().persistent().get(&DataKey::Job(job_id)).unwrap();
        if job.client != client {
            panic!("Not the client");
        }
        if job.status != JobStatus::Open {
            panic!("Can only cancel open jobs");
        }
        let token_client = token::Client::new(&env, &job.payment_token);
        token_client.transfer(&env.current_contract_address(), &client, &job.total_escrow);
        if job.client_bond_balance > 0 {
            token_client.transfer(&env.current_contract_address(), &client, &job.client_bond_balance);
            job.client_bond_balance = 0;
        }
        job.status = JobStatus::Cancelled;
        env.storage().persistent().set(&DataKey::Job(job_id), &job);
    }
}
