import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";
import { sourceLabel, type SkillList } from "./skills";

export function SkillsSettings({ workspace }: { workspace: string }) {
  const [skills, setSkills] = useState<SkillList | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [scan, setScan] = useState(0);

  useEffect(() => {
    let active = true;
    invoke<SkillList>("skills_list", { workspace })
      .then((result) => {
        if (active) setSkills(result);
      })
      .catch((err) => {
        if (active) setError(errorText(err));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [workspace, scan]);

  function refresh() {
    setLoading(true);
    setError("");
    setScan((current) => current + 1);
  }

  return (
    <>
      <div className="skills-heading">
        {skills && skills.skills.length > 0 && !error && (
          <p className="field-hint">
            {skills.skills.length}{" "}
            {skills.skills.length === 1 ? "skill" : "skills"} found
          </p>
        )}
        <button
          type="button"
          onClick={refresh}
          disabled={loading}
          aria-label="Refresh skills"
        >
          {loading ? "Scanning..." : "Refresh"}
        </button>
      </div>

      {error ? (
        <p className="error-text" role="alert">
          {error}
        </p>
      ) : skills === null ? (
        <p className="field-hint" role="status">
          Loading skills...
        </p>
      ) : (
        <>
          {skills.warnings.length > 0 && (
            <details
              className="skills-warnings"
              open={skills.skills.length === 0}
            >
              <summary>
                {skills.warnings.length} warning
                {skills.warnings.length === 1 ? "" : "s"}
              </summary>
              <ul>
                {skills.warnings.map((warning, index) => (
                  <li key={`${index}-${warning}`}>{warning}</li>
                ))}
              </ul>
            </details>
          )}

          {skills.skills.length === 0 ? (
            <p className="field-hint">
              No skills found. Add a file at{" "}
              <code>{"<workspace>/.oaklet/skills/<name>/SKILL.md"}</code> and refresh.
            </p>
          ) : (
            <div className="skills-list">
              {skills.skills.map((skill) => (
                <article className="skill-row" key={skill.name}>
                  <div className="skill-row-head">
                    <span className="skill-name">{skill.name}</span>
                    <span className="skill-source">
                      {sourceLabel(skill.source)}
                    </span>
                  </div>
                  <p className="skill-description">{skill.description}</p>
                  <div className="skill-meta">
                    <span
                      className={`skill-badge${skill.modelInvocable ? "" : " off"}`}
                      title={
                        skill.modelInvocable
                          ? "The model can load this skill"
                          : "The model cannot load this skill"
                      }
                    >
                      model
                    </span>
                    <span
                      className={`skill-badge${skill.userInvocable ? "" : " off"}`}
                      title={
                        skill.userInvocable
                          ? "The user can invoke this skill"
                          : "The user cannot invoke this skill"
                      }
                    >
                      user
                    </span>
                    <code className="skill-path" title={skill.path}>
                      {skill.path}
                    </code>
                  </div>
                </article>
              ))}
            </div>
          )}
        </>
      )}
    </>
  );
}
