import type { TrackDto } from "@/types";

export type TrackAnalysisBucket = "ready" | "analyzing" | "error";

export function isTrackAnalyzed(track: TrackDto): boolean {
  return track.analysis_status === "ready";
}

export function getTrackAnalysisBucket(track: TrackDto): TrackAnalysisBucket {
  if (track.analysis_status === "ready") return "ready";
  if (track.analysis_status === "error") return "error";
  return "analyzing";
}

export interface PartitionedTracks {
  analyzed: TrackDto[];
  toBeAnalyzed: TrackDto[];
}

/**
 * Split tracks into analyzed ("ready") on top and unanalyzed ("to be analyzed") at the bottom.
 * Within "to be analyzed", actively processing/pending tracks appear before failed tracks.
 */
export function partitionTracksByAnalysis(tracks: TrackDto[]): PartitionedTracks {
  const analyzed: TrackDto[] = [];
  const analyzing: TrackDto[] = [];
  const failed: TrackDto[] = [];

  for (const track of tracks) {
    const bucket = getTrackAnalysisBucket(track);
    if (bucket === "ready") {
      analyzed.push(track);
    } else if (bucket === "analyzing") {
      analyzing.push(track);
    } else {
      failed.push(track);
    }
  }

  return {
    analyzed,
    toBeAnalyzed: [...analyzing, ...failed],
  };
}
