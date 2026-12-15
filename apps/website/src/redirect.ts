import { websiteUrl } from '../../../project.config.json';

// Only the HTTP route invokes this Worker. HTTPS serves static assets directly.
export default {
  fetch(request: Request): Response {
    const source = new URL(request.url);
    const target = new URL(websiteUrl);
    target.pathname = source.pathname;
    target.search = source.search;
    return Response.redirect(target.href, 308);
  },
};
