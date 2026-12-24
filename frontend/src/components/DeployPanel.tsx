
import React from "react";
import { Play, Rocket, Hammer, CheckCircle2, AlertCircle } from "lucide-react";

interface DeployPanelProps {
  onCompile: () => void;
  onDeploy: () => void;
  isCompiling: boolean;
  isDeploying: boolean;
  hasCompiled: boolean;
  compileSummary?: string;
  compileError?: string | null;
  contractId?: string;
  preflight?: React.ReactNode;
  deploymentAllowed?: boolean;
  networkLabel?: string;
}

export default function DeployPanel({
  onCompile,
  onDeploy,
  isCompiling,
  isDeploying,
  hasCompiled,
  compileSummary,
  compileError,
  contractId,
  preflight,
  deploymentAllowed = true,
  networkLabel = "Testnet",
}: DeployPanelProps) {
  const compileDisabledClasses = isCompiling
    ? "bg-gray-800 text-gray-300 cursor-not-allowed"
    : "bg-blue-600/10 text-blue-200 hover:bg-blue-600/20 border border-blue-400/40 hover:border-blue-300";

  const deployDisabledClasses =
    !hasCompiled || isDeploying || !deploymentAllowed
      ? "bg-gray-800 text-gray-300 cursor-not-allowed"
      : "bg-green-600 hover:bg-green-500 text-white shadow-[0_0_15px_rgba(22,163,74,0.3)] hover:shadow-[0_0_20px_rgba(22,163,74,0.5)]";

  const liveAnnouncement = compileError
    ? `Compilation failed: ${compileError}`
    : isCompiling
      ? "Compilation in progress."
      : isDeploying
        ? "Deployment in progress."
        : compileSummary
          ? `Compilation successful: ${compileSummary}`
          : contractId
            ? "Contract deployed successfully."
            : "";

  return (
    <div
      className="flex flex-col space-y-4 p-5 bg-gray-900 border border-gray-800 rounded-xl shadow-lg"
      aria-busy={isCompiling || isDeploying}
    >
      <div
        className="sr-only"
        role="status"
        aria-live="polite"
        aria-atomic="true"
      >
        {liveAnnouncement}
      </div>

      <h2 className="text-sm font-semibold text-gray-100 uppercase tracking-widest flex items-center mb-2">
        <Rocket size={16} className="mr-2 text-primary-300" />
        Build & Deploy
      </h2>

      {preflight}

      <div className="grid grid-cols-2 gap-3">
        <button
          type="button"
          onClick={onCompile}
          disabled={isCompiling}
          aria-busy={isCompiling}
          className={`flex items-center justify-center px-4 py-2.5 rounded-lg text-sm font-medium transition-all duration-200 ${compileDisabledClasses}`}
        >
          {isCompiling ? (
            <div
              aria-hidden="true"
              className="animate-spin rounded-full h-4 w-4 border-2 border-b-transparent border-gray-300 mr-2"
            />
          ) : (
            <Hammer size={16} className="mr-2" aria-hidden="true" />
          )}
          {isCompiling ? "Compiling..." : "Compile"}
        </button>

        <button
          type="button"
          onClick={onDeploy}
          disabled={!hasCompiled || isDeploying || !deploymentAllowed}
          aria-busy={isDeploying}
          className={`flex items-center justify-center px-4 py-2.5 rounded-lg text-sm font-medium transition-all duration-200 ${deployDisabledClasses}`}
        >
          {isDeploying ? (
            <div
              aria-hidden="true"
              className="animate-spin rounded-full h-4 w-4 border-2 border-b-transparent border-white mr-2"
            />
          ) : (
            <Play size={16} className="mr-2" aria-hidden="true" />
          )}
          {isDeploying ? "Deploying..." : `Deploy to ${networkLabel}`}
        </button>
      </div>

      {contractId && !compileError && (
        <div className="mt-4 p-3 bg-gray-950 border border-gray-700 rounded-lg">
          <p className="text-xs text-gray-300 mb-1 tracking-wider uppercase">
            Active Contract ID
          </p>
          <div className="font-mono text-sm text-green-200 break-all bg-gray-900 border border-green-700 p-2 rounded">
            {contractId}
          </div>
        </div>
      )}

      {compileSummary && !compileError && (
        <div className="flex items-start gap-3 rounded-lg border border-emerald-700 bg-emerald-950/40 p-3 text-sm text-emerald-100">
          <CheckCircle2
            size={16}
            className="mt-0.5 shrink-0"
            aria-hidden="true"
          />
          <p>{compileSummary}</p>
        </div>
      )}

      {compileError && (
        <div
          role="alert"
          className="flex items-start gap-3 rounded-lg border border-rose-700 bg-rose-950/40 p-3 text-sm text-rose-100"
        >
          <AlertCircle
            size={16}
            className="mt-0.5 shrink-0"
            aria-hidden="true"
          />
          <p>{compileError}</p>
        </div>
      )}
    </div>
  );
}
